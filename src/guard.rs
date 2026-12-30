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
/// Rejects malformed trailing authority junk (e.g. `[::1]evil.test`, `localhost:80@evil.test`).
fn name(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() || h.contains(['/', '?', '#', '@', ' ', '\t']) {
        return String::new();
    }
    if let Some(v6) = h.strip_prefix('[') {
        let Some((addr, rest)) = v6.split_once(']') else {
            return String::new();
        };
        if !rest.is_empty() {
            let Some(port) = rest.strip_prefix(':') else {
                return String::new();
            };
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return String::new();
            }
        }
        return addr.to_string();
    }
    if let Some((hostname, port)) = h.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return String::new();
        }
        return hostname.trim_end_matches('.').to_string();
    }
    h.trim_end_matches('.').to_string()
}

/// Addresses that no website can own: IP numbers, names without a dot, and the
/// names Windows and Docker use for this PC.
fn is_local_name(host: &str, extra: &str) -> bool {
    let n = name(host);
    if n.is_empty() {
        return false;
    }
    let known = matches!(
        n.as_str(),
        "localhost" | "host.docker.internal" | "gateway.docker.internal" | "tauri.localhost"
    );
    known
        || n.parse::<std::net::IpAddr>().is_ok()
        || !n.contains('.')
        || [".localhost", ".local", ".lan", ".internal"]
            .iter()
            .any(|end| n.ends_with(end))
        || extra
            .split([',', ' '])
            .any(|e| !e.is_empty() && name(e) == n)
}

fn allowed(path: &str, headers: &HeaderMap, extra: &str) -> bool {
    let mut host_iter = headers.get_all(header::HOST).iter();
    if let Some(first_host) = host_iter.next() {
        // Fail closed on duplicate or non-UTF-8 Host headers.
        if host_iter.next().is_some() {
            return false;
        }
        let Ok(h) = first_host.to_str() else {
            return false;
        };
        if !is_local_name(h, extra) {
            return false;
        }
    }
    let api = path.starts_with("/_api/");
    if let Some(origin_val) = headers.get(header::ORIGIN) {
        let Ok(origin) = origin_val.to_str() else {
            return false;
        };
        return match origin.split_once("://") {
            // A page: only one served from this PC (case-insensitive scheme!).
            Some((scheme, host))
                if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
            {
                is_local_origin(host, extra)
            }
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
    if n.is_empty() {
        return false;
    }
    n == "localhost"
        || n.ends_with(".localhost")
        || n.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        || n == name(&crate::config::local_host())
        || extra
            .split([',', ' '])
            .any(|e| !e.is_empty() && name(e) == n)
}

/// One owner session per backend lifetime, never part of the health check, the
/// port discovery file, or provider credentials.
pub(crate) fn session() -> &'static str {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        )
    })
}

/// A local launcher keeps the key out of browser command lines, HTTP URLs and logs.
/// The page consumes the fragment immediately and uses tab-scoped storage.
pub fn write_launcher(record: &std::path::Path, addr: std::net::SocketAddr) -> Result<(), String> {
    if !addr.ip().is_loopback() {
        return Ok(());
    }
    let url = format!("http://{addr}/_ui#exo={}", session());
    let html = format!(
        r#"<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer"><title>Open Exo Switch</title><script>location.replace("{url}")</script>"#
    );
    crate::config::atomic_write_file(&record.with_extension("html"), html.as_bytes())
}

fn local_authority(host: &str) -> bool {
    let n = name(host);
    n == "localhost"
        || n.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Mounted on management routes only. Origin checks complement the pairing
/// secret; knowing a loopback address or an editor header is not authentication.
pub async fn management(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/"
        || path == "/_ui"
        || path.starts_with("/_ui/")
        || matches!(path, "/favicon.ico" | "/icon.png")
    {
        return next.run(req).await;
    }
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|s| s.to_str().ok())
        .unwrap_or("");
    let origin_ok = h
        .get_all(header::ORIGIN)
        .iter()
        .all(|s| s.to_str().ok().and_then(|s| s.strip_prefix("http://")) == Some(host));
    let same_site = h
        .get("sec-fetch-site")
        .is_none_or(|v| v == "same-origin" || v == "none");
    let paired = h.get_all("x-exo-session").iter().count() == 1
        && h.get("x-exo-session")
            .is_some_and(|v| v.as_bytes() == session().as_bytes());
    let mut res = if !crate::config::listener_is_loopback()
        || !local_authority(host)
        || !origin_ok
        || !same_site
    {
        (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"message":"Management requires the same loopback dashboard."})),
        )
            .into_response()
    } else if !paired {
        (
            StatusCode::UNAUTHORIZED,
            Json(
                json!({"ok":false,"message":"Open Exo Switch from the tray to pair this window."}),
            ),
        )
            .into_response()
    } else if matches!(path, "/_api/export" | "/_api/cc-switch/export")
        && !h.get("x-exo-export").is_some_and(|v| v == "confirmed")
    {
        (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"message":"Confirm the export from the dashboard."})),
        )
            .into_response()
    } else {
        next.run(req).await
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    res
}

/// The two entry pages contain one static inline script. Nonce it instead of
/// accepting arbitrary inline scripts. Legacy button handlers still use attributes.
pub fn page(html: &str) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let html = html.replacen("<script>", &format!("<script nonce=\"{nonce}\">"), 1);
    let policy=format!("default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; script-src 'self' 'nonce-{nonce}'; script-src-attr 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; worker-src 'self' blob:");
    (
        [
            (header::CONTENT_SECURITY_POLICY, policy.as_str()),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        axum::response::Html(html),
    )
        .into_response()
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
    let local = crate::config::listener_is_loopback();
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
        assert!(!ask("/_api/state", &[("host", "[::1]evil.test")]));
        assert!(!ask("/_api/state", &[("host", "localhost:80@evil.test")]));
        assert!(!ask(
            "/v1/responses",
            &[("host", "127.0.0.1:8791"), ("origin", "HTTP://evil.test")]
        ));
    }
}
