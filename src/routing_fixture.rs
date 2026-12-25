//! Real HTTP boundary, fake models/credentials. Run in an isolated subprocess
//! because the backend's store and Codex watcher normally use the OS home.
use super::*;
use axum::{body::to_bytes, extract::OriginalUri};
use std::sync::atomic::AtomicUsize;

#[test]
fn round_trip() {
    if std::env::var_os("EXO_INTEGRATION_CHILD").is_some() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(15), exercise())
                .await
                .unwrap();
        });
        return;
    }
    let home = std::env::temp_dir().join(format!("exo-routing-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&home).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "routing_fixture::round_trip", "--nocapture"])
        .env("EXO_INTEGRATION_CHILD", "1")
        .env("EXO_TEST_PROFILE", &home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("NO_PROXY", "127.0.0.1,localhost,::1")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(
        out.status.success(),
        "fixture: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn exercise() {
    check_migration();
    let calls = Arc::new(AtomicUsize::new(0));
    let mock = Router::new().fallback({
        let calls = calls.clone();
        move |OriginalUri(uri): OriginalUri, h: HeaderMap, body: Bytes| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::Relaxed);
                match uri.path() {
                    "/v1beta/models/native:generateContent" => {
                        assert_eq!(uri.query(), None);
                        assert_eq!(h["x-goog-api-key"], "synthetic-chosen");
                        assert_eq!(h["user-agent"], "fixture-harness/2");
                        for k in ["authorization","cookie","x-api-key","chatgpt-account-id"] {
                            assert!(!h.contains_key(k), "{k}");
                        }
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        let text = v["contents"][0]["parts"][0]["text"].as_str().unwrap();
                        assert!(text.contains("[[exo-") && !text.contains("dev@example.test"));
                        assert!(v["model"].is_null(), "Gemini model belongs in the path");
                        Json(json!({"modelVersion":"native","candidates":[{"index":0,"finishReason":"STOP",
                            "content":{"role":"model","parts":[{"text":text}]}}]})).into_response()
                    }
                    "/v1/responses" => {
                        let mut stream = String::new();
                        for n in 0..96 {
                            let event = json!({"type":"response.output_item.done","item":{"type":"reasoning","id":n.to_string(),"summary":[],"encrypted_content":"opaque"}});
                            stream.push_str(&format!("data: {event}\n\n"));
                        }
                        stream.push_str("data: {\"type\":\"response.completed\"}\n\n");
                        ([(header::CONTENT_TYPE,"text/event-stream")],stream).into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let cfg = serde_json::from_value(json!({"default_provider":"g","privacy_filter_enabled":true,
        "blocked_models":["small-fallback"], "notify_luna":false,
        "aggregated_models":["exo/g/native"],"providers":{
        "g":{"name":"Gemini","base_url":format!("http://{addr}/v1beta"),"protocol":"gemini","keys":["synthetic-chosen"],"user_agent":"fixture-harness/2"},
        "r":{"name":"Responses","base_url":format!("http://{addr}/v1"),"protocol":"responses","keys":["fixture-r"]}
    }})).unwrap();
    let state = AppState::new(cfg);
    let mut h = HeaderMap::new();
    for k in [
        "authorization",
        "cookie",
        "x-api-key",
        "x-goog-api-key",
        "chatgpt-account-id",
    ] {
        h.insert(k, "local-only".parse().unwrap());
    }
    let request = |pid: &str, path: &str, uri: &str, body: Value| {
        wire::serve(
            state.clone(),
            Some(pid.into()),
            path.into(),
            Method::POST,
            uri.parse().unwrap(),
            h.clone(),
            Bytes::from(body.to_string()),
        )
    };
    let res = request(
        "g",
        "models/small-fallback:generateContent",
        "/v1beta/models/small-fallback:generateContent",
        json!({"contents":[{"parts":[{"text":"test"}]}]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let res = request(
        "g",
        "models/exo/g/native:generateContent",
        "/v1beta/models/exo/g/native:generateContent?key=local-only",
        json!({"contents":[{"role":"user","parts":[{"text":"contact dev@example.test"}]}]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 19).await.unwrap()).unwrap();
    assert_eq!(
        body["candidates"][0]["content"]["parts"][0]["text"],
        "contact dev@example.test"
    );

    let res = request(
        "g",
        "chat/completions",
        "/v1/chat/completions",
        json!({"model":"native","messages":[{"role":"user","content":"contact dev@example.test"}]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 19).await.unwrap()).unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "contact dev@example.test"
    );

    let res = request(
        "r",
        "responses",
        "/v1/responses",
        json!({"model":"native","stream":true,"input":"test"}),
    )
    .await;
    let data = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    assert!(String::from_utf8_lossy(&data).contains("reasoning_loop_detected"));
    assert_eq!(
        calls.load(Ordering::Relaxed),
        3,
        "no transparent replay of the stopped stream"
    );
    server.abort();
}

// Temp profile from round_trip, never the user's CC Switch store.
fn check_migration() {
    let path = config::home_dir().join("source.sqlite");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE providers(id TEXT, app_type TEXT, name TEXT, settings_config TEXT, in_failover_queue INTEGER);
            CREATE TABLE usage_daily_rollups(date TEXT, request_count INTEGER, success_count INTEGER, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER);
            INSERT INTO usage_daily_rollups VALUES('2024-01-02',3,2,15,9,4);").unwrap();
        db.execute("INSERT INTO providers VALUES('one','codex','One',?1,1)", [json!({
            "auth":{"OPENAI_API_KEY":"fixture-only"}, "config":"model_provider='mine'\n[model_providers.mine]\nbase_url='https://one.example/custom/v3'"
        }).to_string()]).unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let state = AppState::new(ProxyConfig::default());
    let import = |usage| cc_compat::import_from_cc_switch_db(&state, path.to_str(), usage).unwrap();
    let first = import(false);
    assert_eq!(
        (
            first.imported_providers,
            first.failover_added,
            first.usage_days_imported
        ),
        (1, 1, 0)
    );
    let second = import(true);
    assert_eq!(
        (
            second.unchanged_providers,
            second.failover_added,
            second.usage_requests_imported
        ),
        (1, 0, 3)
    );
    assert_eq!(import(true).usage_requests_imported, 0);
    let cfg = state.config_snapshot();
    assert_eq!(
        cfg.providers["one"].base_url,
        "https://one.example/custom/v3"
    );
    assert_eq!(cfg.providers["one"].keys, ["fixture-only"]);
    assert_eq!(std::fs::read(path).unwrap(), before);
}
