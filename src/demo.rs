//! Serves the real backend with a made-up profile, so the page can be tried and
//! changed without touching anything on this computer. Start it with
//! `node scripts/demo.mjs`, which prepares the profile.

use super::*;
use axum::extract::Request;
use axum::middleware::{from_fn, Next};
use std::path::Path;

/// Files in `ui/` come from the disk, so a change shows after a reload.
async fn live_files(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let name = if path == "/" {
        "index.html"
    } else {
        path.strip_prefix("/_ui/").unwrap_or_default()
    };
    let kind = match name.rsplit_once('.').map(|(_, end)| end) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        _ => return next.run(request).await,
    };
    if name.contains(['/', '\\', ':']) {
        return next.run(request).await;
    }
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui").join(name);
    match std::fs::read(file).ok() {
        Some(text) => (
            [
                (header::CACHE_CONTROL, "no-cache"),
                (header::CONTENT_TYPE, kind),
            ],
            text,
        )
            .into_response(),
        None => next.run(request).await,
    }
}

#[test]
#[ignore = "runs until it is stopped; use scripts/demo.mjs"]
fn serve() {
    let Some(port) = std::env::var("EXO_DEMO_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    else {
        return;
    };
    assert!(config::sandboxed(), "the demo needs its own profile");
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for app in [
            "codex", "claude", "gemini", "opencode", "grok", "pi", "mcode",
        ] {
            std::fs::create_dir_all(shared::app_dir(app)).unwrap();
        }
        let embedded = std::env::var_os("EXO_DEMO_EMBEDDED").is_some();
        let listener = if embedded {
            // Exercise the real allocation path with the preferred port occupied.
            let socket = allocate_listener(SocketAddr::from(([127, 0, 0, 1], port)), None).unwrap();
            socket.set_nonblocking(true).unwrap();
            tokio::net::TcpListener::from_std(socket).unwrap()
        } else {
            tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .unwrap()
        };
        let addr = listener.local_addr().unwrap();
        config::set_active_addr(addr);
        let mut router = app_router(AppState::new(load_config()));
        if !embedded {
            router = router.layer(from_fn(live_files));
        }
        let record = config::data_dir().join("demo.port");
        guard::write_launcher(&record, addr).unwrap();
        config::atomic_write_file(&record, addr.port().to_string().as_bytes()).unwrap();
        axum::serve(listener, router).await.unwrap();
    });
}
