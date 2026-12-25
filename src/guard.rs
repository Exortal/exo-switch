//! Keeps websites out. Exo listens on this PC only, but a web page can still aim
//! requests at it, or point its own domain name at 127.0.0.1 to read the answers.
//! Tools are not affected: they use a local address and send no page origin.

use axum::extract::Request;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

/// `localhost:8791` -> `localhost`, `[::1]:8791` -> `::1`.
fn name(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    match h.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default().to_string(),
        None => h
            .split(':')
            .next()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_string(),
    }
}

/// Addresses that no website can own: IP numbers, names without a dot, and the
/// names Windows and Docker use for this PC.
fn is_local_name(host: &str, extra: &str) -> bool {
    let n = name(host);
    let known = matches!(
        n.as_str(),
        "localhost" | "host.docker.internal" | "gateway.docker.internal" | "tauri.localhost"
    );
    known
        || n.parse::<std::net::IpAddr>().is_ok()
        || (!n.is_empty() && !n.contains('.'))
        || [".localhost", ".local", ".lan", ".internal"]
            .iter()
            .any(|end| n.ends_with(end))
        || extra
            .split([',', ' '])
            .any(|e| !e.is_empty() && name(e) == n)
}

fn allowed(path: &str, headers: &HeaderMap, extra: &str) -> bool {
    let get = |k: header::HeaderName| headers.get(k).and_then(|v| v.to_str().ok());
    if get(header::HOST).is_some_and(|h| !is_local_name(h, extra)) {
        return false;
    }
    let api = path.starts_with("/_api/");
    if let Some(origin) = get(header::ORIGIN) {
        return match origin.split_once("://") {
            // A page: only one served from this PC.
            Some(("http" | "https", host)) => is_local_origin(host, extra),
            // Desktop apps and extensions may use models, not change settings.
            Some(_) => !api,
            None => false,
        };
    }
    // Pictures, links and scripts carry no origin, but say where they come from.
    !(api
        && headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "cross-site"))
}

/// Another device on the network can serve pages too, so only this PC counts here.
fn is_local_origin(host: &str, extra: &str) -> bool {
    let n = name(host);
    n == "localhost"
        || n.ends_with(".localhost")
        || n.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        || n == name(&crate::config::local_host())
        || extra
            .split([',', ' '])
            .any(|e| !e.is_empty() && name(e) == n)
}

pub async fn only_local(req: Request, next: Next) -> Response {
    let extra = std::env::var("EXO_ALLOWED_HOSTS").unwrap_or_default();
    if allowed(req.uri().path(), req.headers(), &extra) {
        return next.run(req).await;
    }
    let message =
        "Exo Switch only answers this PC. To allow another address, set EXO_ALLOWED_HOSTS.";
    (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "message": message, "error": { "message": message, "type": "forbidden" } }))).into_response()
}

/// Editing local Codex files requires a loopback-only listener and an explicit
/// same-origin dashboard request. Never expose the editor on a shared proxy.
pub async fn local_editor(req: Request, next: Next) -> Response {
    let local = crate::config::local_host()
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    let h = req.headers();
    let same_origin = h
        .get(header::ORIGIN)
        .and_then(|s| s.to_str().ok())
        .and_then(|origin| origin.strip_prefix("http://"))
        .is_some_and(|host| {
            h.get(header::HOST).is_some_and(|v| v == host)
                && (name(host) == "localhost"
                    || name(host)
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback()))
        });
    if local && same_origin && h.get("x-exo-editor").is_some_and(|v| v == "1") {
        return next.run(req).await;
    }
    (StatusCode::FORBIDDEN, Json(json!({"ok":false,"message":"Open the dashboard on a loopback-only Exo Switch instance."}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(path: &str, pairs: &[(&'static str, &str)]) -> bool {
        let mut h = HeaderMap::new();
        pairs.iter().for_each(|(k, v)| {
            h.insert(*k, v.parse().unwrap());
        });
        allowed(path, &h, "proxy.example.com")
    }

    #[test]
    fn tools_and_the_dashboard_get_in() {
        assert!(ask("/v1/responses", &[("host", "127.0.0.1:8791")]));
        assert!(ask("/v1/responses", &[]));
        assert!(ask(
            "/v1/responses",
            &[("host", "host.docker.internal:8791")]
        ));
        assert!(ask("/v1/responses", &[("host", "[::1]:8791")]));
        assert!(ask("/v1/responses", &[("host", "192.168.1.20:8791")]));
        assert!(ask("/v1/responses", &[("host", "proxy.example.com")]));
        assert!(ask(
            "/_api/state",
            &[
                ("host", "localhost:8791"),
                ("origin", "http://localhost:8791"),
                ("sec-fetch-site", "same-origin")
            ]
        ));
        assert!(ask(
            "/v1/responses",
            &[
                ("host", "127.0.0.1:8791"),
                ("origin", "vscode-file://vscode-app")
            ]
        ));
    }

    #[test]
    fn websites_do_not() {
        assert!(!ask("/_api/state", &[("host", "evil.test:8791")]));
        assert!(!ask(
            "/v1/responses",
            &[("host", "127.0.0.1:8791"), ("origin", "https://evil.test")]
        ));
        assert!(!ask(
            "/_api/toggle",
            &[("host", "127.0.0.1:8791"), ("origin", "null")]
        ));
        assert!(!ask(
            "/_api/toggle",
            &[
                ("host", "127.0.0.1:8791"),
                ("origin", "chrome-extension://abc")
            ]
        ));
        assert!(!ask(
            "/_api/state",
            &[("host", "127.0.0.1:8791"), ("sec-fetch-site", "cross-site")]
        ));
        assert!(!ask("/_api/state", &[("host", "127.0.0.1.evil.test")]));
    }
}
