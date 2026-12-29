//! Real HTTP boundary, fake models/credentials. Run in an isolated subprocess
//! because the backend's store and Codex watcher normally use the OS home.
use super::*;
use axum::{
    body::{to_bytes, Body},
    extract::OriginalUri,
};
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
        .env("XDG_CONFIG_HOME", home.join(".config"))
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

fn check_opencode_wiring() {
    let path = config::opencode_config_path();
    assert!(path.starts_with(std::env::var_os("EXO_TEST_PROFILE").unwrap()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let cfg = serde_json::from_value(json!({"providers": {
        "xingchi": {"name":"XingChi", "base_url":"https://example.test/v1", "keys":["fixture"]}
    }}))
    .unwrap();
    let model = "gpt-6.3-astra";
    let wire = || wire_opencode(&cfg, Some("xingchi"), Some(model), &[]);
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
    let old = format!("{}/p/omniai/v1", base_local_url());
    let new = format!("{}/p/xingchi/v1", base_local_url());
    let original = json!({
        "plugins": ["example"],
        "provider": {"other": {}, "exoproxy": {"options": {"baseURL": old}}},
        "providers": {"other": {}, "exoproxy": {
            "package": "@opencode/ai/providers/openai/responses",
            "settings": {"baseURL": old, "timeout": 10000},
            "models": {"stale": {}, (model): {"name":"old", "limit":{"context":512}}}
        }}
    });
    std::fs::write(&path, original.to_string()).unwrap();
    let message = wire().unwrap();
    let saved = read();
    let v2 = &saved["providers"]["exoproxy"];
    assert_eq!(v2["package"], "@opencode/ai/providers/openai-compatible");
    assert_eq!(v2["name"], "Exo Switch (XingChi)");
    assert_eq!(v2["settings"]["baseURL"], new);
    assert_eq!(v2["settings"]["timeout"], 10000);
    assert_eq!(v2["settings"]["apiKey"], "exo-local-key");
    let levels = ["low", "medium", "high"];
    assert_eq!(
        v2["models"],
        json!({(model): {"name": model, "capabilities": {"reasoning": {"supported": true, "effort": levels}}}})
    );
    let v1 = &saved["provider"]["exoproxy"]["models"][model];
    assert_eq!(v1["variants"]["high"], json!({"reasoningEffort": "high"}));
    assert_eq!(saved["model"], format!("exoproxy/{model}"));
    assert_eq!(saved["provider"]["exoproxy"]["options"]["baseURL"], new);
    for key in ["provider", "providers"] {
        assert_eq!(saved[key]["other"], original[key]["other"]);
    }
    assert_eq!(saved["plugins"], original["plugins"]);
    assert!(message.contains("/reload"));
    wire().unwrap();
    assert_eq!(read(), saved);

    let adapter = "@opencode/ai/providers/openai/responses";
    let custom = json!({
        "name": "GPT-6.3 Astra",
        "capabilities": {
            "reasoning": {"supported":true,"effort":["low","medium","high","xhigh","max"]},
            "input":["text","image"], "output":["text"], "tools":true
        },
        "limit": {"context":1050000,"output":128000},
        "variants": {"max":{"reasoningEffort":"max"}}
    });
    let mut existing = saved.clone();
    existing["providers"]["exoproxy"]["package"] = json!(adapter);
    existing["providers"]["exoproxy"]["models"] = json!({(model):custom, "stale":{}});
    existing["provider"]["exoproxy"]["npm"] = json!("@ai-sdk/openai");
    existing["provider"]["exoproxy"]["models"] = json!({(model):{"reasoning":true}});
    std::fs::write(&path, existing.to_string()).unwrap();
    wire().unwrap();
    let rewired = read();
    let v2 = &rewired["providers"]["exoproxy"];
    assert_eq!(v2["package"], adapter);
    assert_eq!(v2["models"], json!({(model):custom}));
    let legacy = &rewired["provider"]["exoproxy"];
    assert_eq!(legacy["npm"], "@ai-sdk/openai");
    assert_eq!(
        legacy["models"],
        json!({(model):{"reasoning":true,"name":model}})
    );
    wire().unwrap();
    assert_eq!(read(), rewired);

    let overrides = config::data_dir().join("opencode-overrides.json");
    std::fs::create_dir_all(overrides.parent().unwrap()).unwrap();
    let patch = json!({"xingchi": {
        "package": "custom-adapter",
        "models": {(model): {"limit":{"context":4096}}, "unselected":{}},
        "legacy_models": {(model): {"name":"Legacy"}}
    }});
    std::fs::write(&overrides, patch.to_string()).unwrap();
    wire().unwrap();
    let saved = read();
    let v2 = &saved["providers"]["exoproxy"];
    assert_eq!(v2["package"], "custom-adapter");
    let mut expected = custom.clone();
    expected["limit"]["context"] = json!(4096);
    assert_eq!(v2["models"], json!({(model):expected}));
    assert_eq!(
        saved["provider"]["exoproxy"]["models"][model],
        json!({"name":"Legacy","reasoning":true})
    );
    let mut combined = cfg.clone();
    combined
        .providers
        .insert("other".into(), combined.providers["xingchi"].clone());
    let ids = vec![
        format!("exo/other/{model}"),
        format!("exo/xingchi@high/{model}"),
    ];
    let board = |pid| wire_opencode(&combined, Some(pid), None, &ids);
    board("other").unwrap();
    let mut multi = read();
    let models = &mut multi["providers"]["exoproxy"]["models"];
    assert!(models[&ids[0]].get("limit").is_none());
    assert_eq!(models[&ids[1]]["limit"]["context"], 4096);
    assert!(models[&ids[1]].get("capabilities").is_none());
    models[&ids[0]]["limit"] = json!({"context":123});
    std::fs::write(&path, multi.to_string()).unwrap();
    board("xingchi").unwrap();
    assert_eq!(
        read()["providers"]["exoproxy"]["models"][&ids[0]]["limit"]["context"],
        123
    );
    std::fs::write(&path, saved.to_string()).unwrap();
    std::fs::write(&overrides, r#"{"xingchi":{"models":[]}}"#).unwrap();
    assert!(wire().is_err());
    assert_eq!(read(), saved);
    std::fs::remove_file(overrides).unwrap();

    let mut responses = cfg.clone();
    responses.providers.get_mut("xingchi").unwrap().protocol = "responses".into();
    std::fs::write(&path, "{}").unwrap();
    wire_opencode(&responses, Some("xingchi"), Some(model), &[]).unwrap();
    assert_eq!(read()["providers"]["exoproxy"]["package"], adapter);

    for input in [
        json!({}),
        json!({"provider": original["provider"]}),
        json!({"providers": original["providers"]}),
    ] {
        std::fs::write(&path, input.to_string()).unwrap();
        wire().unwrap();
        let saved = read();
        assert_eq!(saved["providers"]["exoproxy"]["settings"]["baseURL"], new);
        if input.get("providers").is_some() {
            assert!(saved.get("provider").is_none());
        } else {
            assert_eq!(saved["provider"]["exoproxy"]["options"]["baseURL"], new);
        }
    }
    for invalid in [
        "{",
        "[]",
        r#"{"providers":[]}"#,
        r#"{"providers":{"exoproxy":{"settings":false}}}"#,
        r#"{"providers":{"exoproxy":{"models":[]}}}"#,
    ] {
        std::fs::write(&path, invalid).unwrap();
        assert!(wire().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
    std::fs::remove_file(path).unwrap();
}

fn chat_relay(body: &[u8]) -> Response {
    let chat: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(chat["messages"][0]["content"], "hello");
    let schema = &chat["tools"][0]["function"]["parameters"]["properties"];
    assert_eq!(schema["reasoning_effort"]["type"], "string");
    if let Some(effort) = chat.get("reasoning_effort") {
        assert_eq!(effort, "high");
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {"message":"Unknown parameter: reasoning_effort"}
            })),
        )
            .into_response();
    }
    if chat["stream"] == true {
        let chunk = json!({"choices":[{"delta":{"content":"accepted"},"finish_reason":"stop"}]});
        return (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
            .into_response();
    }
    Json(json!({"choices":[{"message":{"role":"assistant","content":"accepted"},"finish_reason":"stop"}]})).into_response()
}

async fn exercise() {
    check_migration();
    check_opencode_wiring();
    let calls = Arc::new(AtomicUsize::new(0));
    let mock = Router::new().fallback({
        let calls = calls.clone();
        move |OriginalUri(uri): OriginalUri, h: HeaderMap, body: Bytes| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::Relaxed);
                match uri.path() {
                    "/v1/chat/completions" => chat_relay(&body),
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
                        if serde_json::from_slice::<Value>(&body).unwrap()["model"] == "cache-me" {
                            return Json(json!({"model":"cache-me","output":[]})).into_response();
                        }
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
        "c":{"name":"Chat","base_url":format!("http://{addr}/v1"),"protocol":"chat_completions","keys":["fixture-c"]},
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
    state.update_config(|cfg| {
        cfg.external_cache_enabled = true;
        cfg.privacy_filter_enabled = false;
    });
    let replay = || {
        request(
            "r",
            "responses",
            "/v1/responses",
            json!({"model":"cache-me","input":"hello"}),
        )
    };
    for expected in ["MISS", "HIT"] {
        let res = replay().await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["x-exo-cache"], expected);
        let data = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&data).unwrap()["model"],
            "cache-me"
        );
    }
    state.update_config(|cfg| cfg.blocked_models.push("cache-me".into()));
    assert_eq!(replay().await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    state.update_config(|cfg| cfg.external_cache_enabled = false);
    for stream in [false, true] {
        let before = calls.load(Ordering::Relaxed);
        let res = request("c", "responses", "/v1/responses", json!({
            "model":"effort-test", "input":"hello", "stream":stream, "reasoning":{"effort":"high"},
            "tools":[{"type":"function","name":"example","parameters":{
                "type":"object","properties":{"reasoning_effort":{"type":"string"}}
            }}]
        })).await;
        assert_eq!(res.status(), StatusCode::OK);
        let data = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert!(String::from_utf8_lossy(&data).contains("accepted"));
        assert_eq!(calls.load(Ordering::Relaxed), before + 2);
    }
    server.abort();
    check_session_filter_e2e().await;
    check_cut_streams_are_not_whole().await;
}

/// A provider that drops the connection must never look like a finished answer.
async fn check_cut_streams_are_not_whole() {
    let mock = Router::new().fallback(|OriginalUri(uri): OriginalUri, body: Bytes| async move {
        let v: Value = serde_json::from_slice(&body).unwrap();
        if v["model"] == "failed" {
            let failure = json!({"type":"error","error":{"message":"fixture failed"}});
            return if v["stream"] == true {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    format!("event: error\ndata: {failure}\n\n"),
                )
                    .into_response()
            } else {
                Json(failure).into_response()
            };
        }
        let first = if uri.path().ends_with("/responses") {
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r\"}}\n\n"
        } else {
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n"
        };
        // "late" breaks after Exo has started to pass the answer on.
        let text = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
        let late = v["model"] == "late";
        let stream = cut_stream(first, late.then_some(text));
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from_stream(stream),
        )
            .into_response()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let provider = |protocol: &str| json!({"name":protocol,"base_url":format!("http://{addr}/v1"),"protocol":protocol,"keys":["fixture"]});
    let state = AppState::new(
        serde_json::from_value(
            json!({"default_provider":"r","max_retries":1,"notify_luna":false,
            "providers":{"r":provider("responses"),"c":provider("chat_completions")}}),
        )
        .unwrap(),
    );
    for (pid, sub, model) in [
        ("r", "responses", "early"),
        ("r", "responses", "late"),
        ("c", "chat/completions", "early"),
    ] {
        let failed = state.failed_requests.load(Ordering::Relaxed);
        let res = wire::serve(
            state.clone(),
            Some(pid.into()),
            sub.into(),
            Method::POST,
            format!("/v1/{sub}").parse().unwrap(),
            HeaderMap::new(),
            Bytes::from(json!({"model":model,"stream":true,"input":"x","messages":[{"role":"user","content":"x"}]}).to_string()),
        )
        .await;
        let whole =
            res.status() == StatusCode::OK && to_bytes(res.into_body(), 1 << 18).await.is_ok();
        assert!(
            !whole,
            "{sub} {model}: a cut stream ended as if it were whole"
        );
        assert_eq!(
            state.failed_requests.load(Ordering::Relaxed),
            failed + 1,
            "{sub} {model}: a cut stream was counted as a success"
        );
    }
    // Headers alone do not make an inference successful. Run both native
    // Responses and the Chat-to-Responses adapter through the real proxy.
    for pid in ["r", "c"] {
        for streaming in [true, false] {
            let before = state.failed_requests.load(Ordering::Relaxed);
            let res = wire::serve(
                state.clone(),
                Some(pid.into()),
                "responses".into(),
                Method::POST,
                "/v1/responses".parse().unwrap(),
                HeaderMap::new(),
                Bytes::from(json!({"model":"failed","stream":streaming,"input":"hi"}).to_string()),
            )
            .await;
            assert_eq!(
                res.status(),
                if streaming {
                    StatusCode::OK
                } else {
                    StatusCode::BAD_GATEWAY
                }
            );
            let payload = to_bytes(res.into_body(), 1 << 18).await.unwrap();
            assert!(!String::from_utf8_lossy(&payload).contains("response.completed"));
            assert_eq!(state.failed_requests.load(Ordering::Relaxed), before + 1);
            assert_ne!(
                state.probe_states.lock().unwrap()[pid].model_results["failed"].state,
                "ok"
            );
        }
    }
    server.abort();
}

/// Sends the pieces, then breaks the connection.
fn cut_stream(
    first: &'static str,
    second: Option<&'static str>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
    let pieces = std::iter::once(first).chain(second);
    futures_util::stream::unfold(pieces, |mut left| async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        match left.next() {
            Some(piece) => Some((Ok(Bytes::from_static(piece.as_bytes())), left)),
            None => Some((Err(std::io::Error::other("cut")), left)),
        }
    })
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

async fn check_session_filter_e2e() {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

    let seen_folded_prefixes = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sse_fail_hits = Arc::new(AtomicUsize::new(0));
    let eof_hits = Arc::new(AtomicUsize::new(0));
    let seen_rotated_hdrs = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    let mock = Router::new().fallback({
        let seen_folded_prefixes = seen_folded_prefixes.clone();
        let sse_fail_hits = sse_fail_hits.clone();
        let eof_hits = eof_hits.clone();
        let seen_rotated_hdrs = seen_rotated_hdrs.clone();
        move |OriginalUri(uri): OriginalUri, h: HeaderMap, body: Bytes| {
            let seen_folded_prefixes = seen_folded_prefixes.clone();
            let sse_fail_hits = sse_fail_hits.clone();
            let eof_hits = eof_hits.clone();
            let seen_rotated_hdrs = seen_rotated_hdrs.clone();
            async move {
                if uri.path() != "/v1/responses" {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let v: Value = serde_json::from_slice(&body).unwrap();
                let key = v
                    .get("prompt_cache_key")
                    .and_then(Value::as_str)
                    .unwrap_or("");

                // 1. Pirten cumulative session cap on original key -> must rotate valid UUIDv7 in BOTH body and headers
                if key == "capped_session_orig" {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error":{"message":"本会话累计调用已达 100 次上限"}})),
                    )
                        .into_response();
                }
                if let Some(sid) = h.get("x-codex-session-id").and_then(|x| x.to_str().ok()) {
                    if sid != "capped_session_orig" && key == sid {
                        seen_rotated_hdrs.lock().unwrap().push(sid.to_string());
                    }
                }

                // 2. Reject any undecryptable encrypted_content (including real amsg_* hydration error)
                let raw_txt = String::from_utf8_lossy(&body);
                if raw_txt.contains("encrypted_content") {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error":{"message":"The encrypted content for item amsg_123 could not be verified. Reason: encrypted content hydration failed"}})),
                    )
                        .into_response();
                }

                // 3. Record any compacted archive prefixes
                if let Some(arr) = v.get("input").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(txt) = item.pointer("/content/0/text").and_then(Value::as_str) {
                            if txt.contains("<compacted_conversation_history") {
                                seen_folded_prefixes.lock().unwrap().push(txt.to_string());
                            }
                        }
                    }

                    // Case B: HTTP 200 SSE response.failed ("当前会话模型已回复 100 轮") after response.created
                    if key == "sess_sse_200_fail" && arr.len() > 80 {
                        sse_fail_hits.fetch_add(1, AOrd::Relaxed);
                        let sse_err = concat!(
                            "event: response.created\n",
                            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-6.3-astra\",\"status\":\"in_progress\"}}\n\n",
                            "event: response.failed\n",
                            "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_1\",\"status\":\"failed\",\"error\":{\"code\":\"session_turn_limit_exceeded\",\"message\":\"当前会话模型已回复 100 轮，达到上限\"}}}\n\n"
                        );
                        return ([(header::CONTENT_TYPE, "text/event-stream")], sse_err).into_response();
                    }

                    // Case C: Premature SSE EOF after response.created on a 60-step session
                    if key == "sess_premature_eof" && arr.len() > 80 {
                        eof_hits.fetch_add(1, AOrd::Relaxed);
                        let sse_cut = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_cut\",\"model\":\"gpt-6.3-astra\",\"status\":\"in_progress\"}}\n\n";
                        return ([(header::CONTENT_TYPE, "text/event-stream")], sse_cut).into_response();
                    }

                    // Case A: Strict 100-turn upstream ceiling (measured via dual turns)
                    let m = crate::session_filter::count_turn_metrics(arr);
                    if m.dual > 100 {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":{"message":"Conversation exceeded the 100 turn limit"}})),
                        )
                            .into_response();
                    }
                }

                // Succeed with a valid Responses SSE stream or JSON depending on stream flag
                if v.get("stream").and_then(Value::as_bool) == Some(true) {
                    let sse = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"model\":\"gpt-6.3-astra\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n\n";
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                } else {
                    Json(json!({"id":"resp_ok","model":"gpt-6.3-astra","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":10,"output_tokens":2}})).into_response()
                }
            }
        }
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let cfg = serde_json::from_value(json!({
        "default_provider": "strict100",
        "session_filter_mode": "auto",
        "providers": {
            "strict100": {
                "name": "Strict100",
                "base_url": format!("http://{addr}/v1"),
                "protocol": "responses",
                "keys": ["fixture-key"],
                "stealth_mode": true
            }
        }
    }))
    .unwrap();
    let state = AppState::new(cfg);

    let send_raw = |headers: HeaderMap, body: Bytes| {
        wire::serve(
            state.clone(),
            Some("strict100".into()),
            "responses".into(),
            Method::POST,
            "/p/strict100/v1/responses".parse().unwrap(),
            headers,
            body,
        )
    };
    let send = |body: Value| send_raw(HeaderMap::new(), Bytes::from(body.to_string()));

    let make_autonomous_codex = |key: &str, steps: usize| {
        let mut input = vec![
            json!({"role":"developer","content":"Be concise"}),
            json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":"Build the racing game"},
                {"type":"input_image","image_url":"data:image/png;base64,BBBB"}
            ]}),
        ];
        for i in 0..steps {
            if i % 15 == 0 {
                input.push(json!({"role":"developer","content":"<current_time_reminder>now</current_time_reminder>"}));
            }
            input.push(json!({"type":"custom_tool_call","call_id":format!("c{i}"),"name":"apply_patch","input":"*** Begin Patch"}));
            input.push(json!({"type":"custom_tool_call_output","call_id":format!("c{i}"),"output":"patched ok"}));
        }
        json!({"model":"gpt-6.3-astra","stream":true,"prompt_cache_key":key,"input":input})
    };

    // Case A: Gzip-compressed 120-step autonomous Codex request (single user prompt + 120 custom_tool_calls!)
    // Must decompress at wire::serve, proactively compact below 100 turns, and return HTTP 200!
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(
        make_autonomous_codex("sess_120_gz", 120)
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let gz_body = Bytes::from(enc.finish().unwrap());
    let mut gz_hdrs = HeaderMap::new();
    gz_hdrs.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
    let res1 = send_raw(gz_hdrs, gz_body).await;
    assert_eq!(
        res1.status(),
        StatusCode::OK,
        "gzip 120-step Codex session must silently compact to HTTP 200"
    );
    let body1 = to_bytes(res1.into_body(), 1 << 18).await.unwrap();
    assert!(String::from_utf8_lossy(&body1).contains("response.completed"));
    assert!(state.turns_folded.load(Ordering::Relaxed) >= 1);

    // Step 121 on same session: pinned watermark must emit BYTE-IDENTICAL compacted prefix for >95% prompt caching!
    let res2 = send(make_autonomous_codex("sess_120_gz", 121)).await;
    assert_eq!(res2.status(), StatusCode::OK);
    {
        let prefixes = seen_folded_prefixes.lock().unwrap();
        assert!(prefixes.len() >= 2, "expected 2 compacted prefixes");
        assert_eq!(
            prefixes[0], prefixes[1],
            "consecutive turns must share byte-identical pinned watermark prefix for prompt cache"
        );
    }

    // Case B: HTTP 200 SSE `response.failed` ("当前会话模型已回复 100 轮") after `response.created`
    // Must be intercepted in SSE peek BEFORE flushing headers, silently compacted, and retried to HTTP 200!
    let res_sse_fail = send(make_autonomous_codex("sess_sse_200_fail", 60)).await;
    assert_eq!(res_sse_fail.status(), StatusCode::OK);
    let body_sse_fail = to_bytes(res_sse_fail.into_body(), 1 << 18).await.unwrap();
    let txt_sse_fail = String::from_utf8_lossy(&body_sse_fail);
    assert!(
        txt_sse_fail.contains("response.completed") && !txt_sse_fail.contains("response.failed"),
        "HTTP 200 SSE response.failed must be rescued transparently: {txt_sse_fail}"
    );
    assert_eq!(sse_fail_hits.load(AOrd::Relaxed), 1);

    // Case C: Premature SSE EOF (`response.created` then stream closed before `response.completed`)
    // Must self-heal via Silent Compaction on long sessions instead of surfacing stream disconnected!
    let res_eof = send(make_autonomous_codex("sess_premature_eof", 60)).await;
    assert_eq!(res_eof.status(), StatusCode::OK);
    let body_eof = to_bytes(res_eof.into_body(), 1 << 18).await.unwrap();
    assert!(
        String::from_utf8_lossy(&body_eof).contains("response.completed"),
        "premature SSE EOF on long thread must self-heal via Silent Compaction"
    );
    assert_eq!(eof_hits.load(AOrd::Relaxed), 1);

    // Case D: Real `amsg_*` encrypted content hydration failure -> reactive decrypt repair -> HTTP 200!
    let enc_req = json!({
        "model": "gpt-6.3-astra",
        "stream": false,
        "prompt_cache_key": "sess_decrypt",
        "input": [
            {"type":"message","role":"user","content":[{"type":"input_text","text":"continue"}]},
            {"type":"reasoning","id":"rs_foreign","summary":[{"type":"summary_text","text":"plan"}],"encrypted_content":"foreign_blob"},
            {"type":"agent_message","id":"amsg_123","encrypted_content":"foreign_amsg"},
            {"type":"function_call","call_id":"fc1","name":"shell","arguments":"{}"},
            {"type":"function_call_output","call_id":"fc1","output":"ok","encrypted_content":"foreign_out"}
        ]
    });
    let res_dec = send(enc_req).await;
    assert_eq!(
        res_dec.status(),
        StatusCode::OK,
        "undecryptable amsg/reasoning encrypted_content must auto-repair"
    );
    assert!(state.decrypt_repairs.load(Ordering::Relaxed) >= 1);

    // Case E: Pirten cumulative session cap -> valid RFC 9562 UUIDv7 rotation across body + headers -> HTTP 200!
    let cap_req = json!({
        "model": "gpt-6.3-astra",
        "stream": false,
        "prompt_cache_key": "capped_session_orig",
        "input": [{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}]
    });
    let mut cap_hdrs = HeaderMap::new();
    cap_hdrs.insert("x-codex-session-id", "capped_session_orig".parse().unwrap());
    let res_rot = send_raw(cap_hdrs, Bytes::from(cap_req.to_string())).await;
    assert_eq!(
        res_rot.status(),
        StatusCode::OK,
        "capped session must auto-rotate UUIDv7 alias"
    );
    assert!(state.session_rotations.load(Ordering::Relaxed) >= 1);
    {
        let hdrs = seen_rotated_hdrs.lock().unwrap();
        assert_eq!(
            hdrs.len(),
            1,
            "x-codex-session-id must rotate in sync with prompt_cache_key"
        );
        assert_eq!(
            hdrs[0].len(),
            36,
            "rotated alias must be valid 36-char UUIDv7"
        );
        assert_eq!(
            hdrs[0].as_bytes()[14],
            b'7',
            "rotated alias must be RFC 9562 UUIDv7"
        );
    }

    server.abort();
}
