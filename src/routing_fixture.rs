//! Real HTTP boundary, fake models/credentials. Run in an isolated subprocess
//! because the backend's store and Codex watcher normally use the OS home.
use super::*;
use axum::{
    body::{to_bytes, Body},
    extract::OriginalUri,
};
use futures_util::StreamExt as _;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;

#[test]
fn round_trip() {
    isolated("routing_fixture::round_trip", exercise());
}

#[test]
fn every_format_with_every_provider() {
    isolated(
        "routing_fixture::every_format_with_every_provider",
        check_every_format_with_every_provider(),
    );
}

fn isolated(name: &str, work: impl std::future::Future<Output = ()>) {
    if std::env::var_os("EXO_INTEGRATION_CHILD").is_some() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(180), work)
                .await
                .unwrap();
        });
        return;
    }
    let home = std::env::temp_dir().join(format!("exo-routing-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&home).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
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
        "fixture: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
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
    check_responses_only_provider().await;
}

/// OpenCode asks in Chat Completions. A relay that only takes Responses must still answer it,
/// with permitted negotiation and without a key on this PC. Explicit protocol choices stay fixed.
async fn check_responses_only_provider() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let mock = Router::new().fallback(move |OriginalUri(uri): OriginalUri, body: Bytes| {
        let log = log.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap();
            log.lock().unwrap().push(uri.path().to_string());
            if uri.path() == "/v1/chat/completions" {
                let error = if v["model"] == "bad" {
                    json!({"message":"bad request","code":"invalid"})
                } else {
                    json!({"message":"use the other one","code":"chat_completions_disabled"})
                };
                return (StatusCode::BAD_REQUEST, Json(json!({"error":error}))).into_response();
            }
            assert_eq!(v["input"][0]["content"], "hi");
            assert_eq!(v["tools"][0]["name"], "read");
            assert_eq!(v["reasoning"]["effort"], "max");
            let call = json!({"type":"function_call","call_id":"c1","name":"read","arguments":"{}"});
            let done = json!({"id":"r","model":"m","status":"completed","output":[call],"usage":{"input_tokens":3,"output_tokens":2}});
            if v["stream"] != true {
                return Json(done).into_response();
            }
            let stream: String = [
                json!({"type":"response.created","response":{"id":"r","model":"m"}}),
                json!({"type":"response.output_text.delta","delta":"hello"}),
                json!({"type":"response.output_item.done","item":call}),
                json!({"type":"response.completed","response":done}),
            ]
            .iter()
            .map(|e| format!("data: {e}\n\n"))
            .collect();
            ([(header::CONTENT_TYPE, "text/event-stream")], stream).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let provider = |protocol: &str| json!({"name":protocol,"base_url":format!("http://{addr}/v1"),"protocol":protocol,"stealth_protocol_retry":true,"keys":if protocol == "auto" { json!([]) } else { json!(["fixture"]) }});
    let state = AppState::new(
        serde_json::from_value(
            json!({"default_provider":"a","max_retries":1,"notify_luna":false,"auto_failover":false,
            "aggregated_models":["exo/a/gpt-6.3-astra","exo/a/bad","exo/c/gpt-6.3-astra"],
            "providers":{"a":provider("auto"),"c":provider("chat_completions")}}),
        )
        .unwrap(),
    );
    let ask = |pid: &'static str, model: &'static str, stream: bool| {
        let state = state.clone();
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().clear();
            let res = wire::serve(
                state, Some(pid.into()), "chat/completions".into(), Method::POST,
                "/v1/chat/completions".parse().unwrap(), HeaderMap::new(),
                Bytes::from(json!({"model":format!("exo/{pid}@max/{model}"),"stream":stream,
                    "messages":[{"role":"user","content":"hi"}],
                    "tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]}).to_string()),
            )
            .await;
            let status = res.status();
            let text = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            let paths = seen.lock().unwrap().clone();
            (status, String::from_utf8(text.to_vec()).unwrap(), paths)
        }
    };
    let (chat, responses) = ("/v1/chat/completions", "/v1/responses");

    let (status, text, paths) = ask("a", "gpt-6.3-astra", true).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(paths, [chat, responses]);
    assert!(
        text.contains("\"content\":\"hello\"") && text.contains("\"name\":\"read\""),
        "{text}"
    );
    assert!(
        text.contains("\"finish_reason\":\"tool_calls\"") && text.contains("[DONE]"),
        "{text}"
    );

    let (status, text, paths) = ask("a", "gpt-6.3-astra", false).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(
        paths,
        [chat, responses],
        "streaming and non-streaming hints are independent"
    );
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        answer["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "read"
    );

    let (status, _, paths) = ask("a", "bad", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(paths.iter().all(|p| p == chat), "{paths:?}");
    let (status, _, paths) = ask("c", "gpt-6.3-astra", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        paths.iter().all(|p| p == chat),
        "an explicit protocol stays fixed"
    );
    server.abort();
}

/// What a provider says about an address or format it doesn't have.
const REFUSALS: &[(u16, &str, &str)] = &[
    (404, "text/plain", "404 page not found"),
    (404, "application/json", ""),
    (404, "application/json", r#"{"detail":"Not Found"}"#),
    (
        404,
        "text/html",
        "<html><title>404</title><body>nginx</body></html>",
    ),
    (
        404,
        "application/json",
        r#"{"error":{"message":"Invalid URL (POST /v1/PATH)","type":"invalid_request_error"}}"#,
    ),
    (
        405,
        "application/json",
        r#"{"detail":"Method Not Allowed"}"#,
    ),
    (501, "application/json", r#"{"error":"not implemented"}"#),
    (
        400,
        "application/json",
        r#"{"error":{"message":"This model is not supported on /v1/PATH. See https://docs.example.test/api"}}"#,
    ),
    (
        403,
        "application/json",
        r#"{"error":{"message":"/v1/PATH is disabled for this group","code":"forbidden"}}"#,
    ),
    (
        500,
        "application/json",
        r#"{"error":{"message":"not implemented","type":"new_api_error","code":"convert_request_failed"}}"#,
    ),
    (
        400,
        "application/json",
        "{\"error\":{\"message\":\"该模型不支持 /v1/PATH 接口\"}}",
    ),
    (
        200,
        "text/html; charset=utf-8",
        "<!doctype html><html><body>Welcome</body></html>",
    ),
];
/// Errors that have nothing to do with the format.
const OTHER_ERRORS: &[(u16, &str)] = &[
    (
        404,
        r#"{"error":{"message":"The model `m` does not exist","code":"model_not_found"}}"#,
    ),
    (
        400,
        r#"{"error":{"message":"Unsupported parameter: 'top_k'. See https://docs.example.test/api-reference/chat/completions and https://docs.example.test/responses"}}"#,
    ),
    (
        400,
        r#"{"error":{"message":"/messages/0/content: unsupported part"}}"#,
    ),
    (
        403,
        r#"{"error":{"message":"official clients only","code":"client_not_allowed"}}"#,
    ),
    (401, r#"{"error":{"message":"bad key"}}"#),
    (402, r#"{"error":{"message":"no balance left"}}"#),
    (413, r#"{"error":{"message":"too long"}}"#),
];

/// "hello" and a call of `read`, in the format of `path`.
fn provider_answer(path: &str, stream: bool) -> Response {
    let args = r#"{"path":"a.txt"}"#;
    let (whole, events) = match path {
        "/v1/responses" => {
            let text = json!({"type":"message","id":"m1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hello","annotations":[]}]});
            let call = json!({"type":"function_call","id":"f1","call_id":"c1","name":"read","arguments":args,"status":"completed"});
            let done = json!({"id":"r","object":"response","model":"m","status":"completed","output":[text,call],"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}});
            (
                done.clone(),
                vec![
                    json!({"type":"response.created","response":{"id":"r","model":"m","status":"in_progress","output":[]}}),
                    json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"m1","role":"assistant","content":[]}}),
                    json!({"type":"response.output_text.delta","item_id":"m1","output_index":0,"content_index":0,"delta":"hello"}),
                    json!({"type":"response.output_item.done","output_index":0,"item":text}),
                    json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"f1","call_id":"c1","name":"read","arguments":""}}),
                    json!({"type":"response.function_call_arguments.delta","item_id":"f1","output_index":1,"delta":args}),
                    json!({"type":"response.function_call_arguments.done","item_id":"f1","output_index":1,"arguments":args}),
                    json!({"type":"response.output_item.done","output_index":1,"item":call}),
                    json!({"type":"response.completed","response":done}),
                ],
            )
        }
        "/v1/chat/completions" => {
            let call = json!({"index":0,"id":"c1","type":"function","function":{"name":"read","arguments":args}});
            let part = |delta: Value, why: Value| json!({"id":"r","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":delta,"finish_reason":why}]});
            (
                json!({"id":"r","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"finish_reason":"tool_calls","message":{"role":"assistant","content":"hello","tool_calls":[call]}}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}),
                vec![
                    part(json!({"role":"assistant","content":"hello"}), Value::Null),
                    part(json!({"tool_calls":[call]}), Value::Null),
                    part(json!({}), json!("tool_calls")),
                ],
            )
        }
        "/v1/messages" => {
            let call = json!({"type":"tool_use","id":"c1","name":"read","input":{"path":"a.txt"}});
            (
                json!({"id":"r","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"hello"},call],"stop_reason":"tool_use","stop_sequence":null,"usage":{"input_tokens":3,"output_tokens":2}}),
                vec![
                    json!({"type":"message_start","message":{"id":"r","type":"message","role":"assistant","model":"m","content":[],"stop_reason":null,"usage":{"input_tokens":3,"output_tokens":0}}}),
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}),
                    json!({"type":"content_block_stop","index":0}),
                    json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c1","name":"read","input":{}}}),
                    json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":args}}),
                    json!({"type":"content_block_stop","index":1}),
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":2}}),
                    json!({"type":"message_stop"}),
                ],
            )
        }
        _ => {
            let text = json!({"text":"hello"});
            let call = json!({"functionCall":{"id":"c1","name":"read","args":{"path":"a.txt"}}});
            let usage = json!({"promptTokenCount":3,"candidatesTokenCount":2,"totalTokenCount":5});
            (
                json!({"candidates":[{"index":0,"content":{"role":"model","parts":[text,call]},"finishReason":"STOP"}],"modelVersion":"m","usageMetadata":usage}),
                vec![
                    json!({"candidates":[{"index":0,"content":{"role":"model","parts":[text]}}],"modelVersion":"m"}),
                    json!({"candidates":[{"index":0,"content":{"role":"model","parts":[call]},"finishReason":"STOP"}],"modelVersion":"m","usageMetadata":usage}),
                ],
            )
        }
    };
    if !stream {
        return Json(whole).into_response();
    }
    let mut out: String = events
        .iter()
        .map(|e| match e["type"].as_str() {
            Some(kind) => format!("event: {kind}\ndata: {e}\n\n"),
            None => format!("data: {e}\n\n"),
        })
        .collect();
    if path == "/v1/chat/completions" {
        out.push_str("data: [DONE]\n\n");
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], out).into_response()
}

/// Every app format against every provider format and every way to refuse one: the app must get
/// the text and the tool call in its own format, and the second time without a detour.
async fn check_every_format_with_every_provider() {
    const PROVIDERS: &[&str] = &[
        "/v1/responses",
        "/v1/chat/completions",
        "/v1/messages",
        "/v1/models/m:generateContent",
    ];
    // Which addresses each provider was asked at. A provider is known by its key.
    let seen = Arc::new(std::sync::Mutex::new(HashMap::<String, Vec<String>>::new()));
    let log = seen.clone();
    let mock = Router::new().fallback(
        move |OriginalUri(uri): OriginalUri, h: HeaderMap, body: Bytes| {
            let log = log.clone();
            async move {
                let path = uri.path().to_string();
                let key = h
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.trim_start_matches("Bearer ").to_string())
                    .or_else(|| {
                        h.get("x-goog-api-key")
                            .or(h.get("x-api-key"))
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                log.lock()
                    .unwrap()
                    .entry(key.clone())
                    .or_default()
                    .push(path.clone());
                let mut parts = key.split('-').skip(1).map(|n| n.parse::<usize>().unwrap());
                let (speaks, how) = (parts.next().unwrap(), parts.next().unwrap());
                if key.starts_with("other") {
                    let (status, text) = OTHER_ERRORS[how];
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        [(header::CONTENT_TYPE, "application/json")],
                        text,
                    )
                        .into_response();
                }
                let format_path = path.replace(":streamGenerateContent", ":generateContent");
                if format_path != PROVIDERS[speaks] {
                    let (status, kind, text) = REFUSALS[how];
                    let text = text.replace("PATH", path.trim_start_matches("/v1/"));
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        [(header::CONTENT_TYPE, kind)],
                        text,
                    )
                        .into_response();
                }
                let v: Value = serde_json::from_slice(&body).unwrap();
                if speaks != 3 {
                    assert_eq!(v["model"], "m");
                }
                assert_eq!(
                    v["tools"].as_array().map(Vec::len),
                    Some(1),
                    "{key} {path}: {v}"
                );
                assert!(v.to_string().contains("say hello"), "{key} {path}: {v}");
                provider_answer(
                    &format_path,
                    v["stream"] == true || path.contains(":streamGenerateContent"),
                )
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let schema = json!({"type":"object","properties":{"path":{"type":"string"}}});
    type ClientFixture<'a> = (&'static str, Box<dyn Fn(bool) -> (String, Value) + 'a>);
    let apps: [ClientFixture<'_>; 4] = [
        (
            "responses",
            Box::new(|stream| {
                (
                    "responses".into(),
                    json!({"model":"m","stream":stream,"input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"say hello"}]}],
            "tools":[{"type":"function","name":"read","description":"","parameters":schema}]}),
                )
            }),
        ),
        (
            "chat",
            Box::new(|stream| {
                (
                    "chat/completions".into(),
                    json!({"model":"m","stream":stream,"messages":[{"role":"system","content":"be nice"},{"role":"user","content":"say hello"}],
            "tools":[{"type":"function","function":{"name":"read","parameters":schema}}]}),
                )
            }),
        ),
        (
            "messages",
            Box::new(|stream| {
                (
                    "messages".into(),
                    json!({"model":"m","stream":stream,"max_tokens":64,"messages":[{"role":"user","content":"say hello"}],
            "tools":[{"name":"read","input_schema":schema}]}),
                )
            }),
        ),
        (
            "gemini",
            Box::new(|stream| {
                (
                    format!(
                        "models/m:{}",
                        if stream {
                            "streamGenerateContent?alt=sse"
                        } else {
                            "generateContent"
                        }
                    ),
                    json!({"contents":[{"role":"user","parts":[{"text":"say hello"}]}],"tools":[{"functionDeclarations":[{"name":"read","parametersJsonSchema":schema}]}]}),
                )
            }),
        ),
    ];

    let mut rounds = Vec::new();
    for (a, _) in apps.iter().enumerate() {
        for stream in [false, true] {
            for stealth in [true, false] {
                for speaks in 0..PROVIDERS.len() {
                    rounds.extend((0..REFUSALS.len()).map(|how| {
                        (
                            a,
                            stream,
                            stealth,
                            format!(
                                "speaks-{speaks}-{how}-{a}-{}-{}",
                                stream as u8, stealth as u8
                            ),
                        )
                    }));
                }
                rounds.extend((0..OTHER_ERRORS.len()).map(|how| {
                    (
                        a,
                        stream,
                        stealth,
                        format!("other-0-{how}-{a}-{}-{}", stream as u8, stealth as u8),
                    )
                }));
            }
        }
    }
    let run = |(a, stream, _, id): &(usize, bool, bool, String), state: Arc<AppState>| {
        let (a, stream, id) = (*a, *stream, id.clone());
        let (apps, seen) = (&apps, &seen);
        async move {
            let mut bad = Vec::new();
            let (name, request) = &apps[a];
            for again in [false, true] {
                seen.lock().unwrap().remove(&id);
                let (path, body) = request(stream);
                let (sub, version) = (
                    path.split('?').next().unwrap().to_string(),
                    if *name == "gemini" { "v1beta" } else { "v1" },
                );
                let res = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                    let res = wire::serve(
                        state.clone(),
                        Some(id.clone()),
                        sub,
                        Method::POST,
                        format!("/{version}/{path}").parse().unwrap(),
                        HeaderMap::new(),
                        Bytes::from(body.to_string()),
                    )
                    .await;
                    let status = res.status();
                    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
                    (status, String::from_utf8(bytes.to_vec()).unwrap())
                })
                .await
                .unwrap_or_else(|_| {
                    let asked = seen.lock().unwrap().get(&id).cloned().unwrap_or_default();
                    panic!("{name} {id} again={again}: request timed out after {asked:?}")
                });
                let (status, text) = res;
                let asked = seen.lock().unwrap().get(&id).cloned().unwrap_or_default();
                let ok = if id.starts_with("other") {
                    // Asked at one address only, and told as it was.
                    !asked.is_empty()
                        && asked.iter().all(|p| *p == asked[0])
                        && !status.is_success()
                } else {
                    let call = match *name {
                        "responses" => "\"type\":\"function_call\"",
                        "chat" => "\"tool_calls\"",
                        "messages" => "\"tool_use\"",
                        _ => "\"functionCall\"",
                    };
                    status == StatusCode::OK
                        && text.contains("hello")
                        && text.contains(call)
                        && text.contains("read")
                        && text.contains("a.txt")
                        && (!again || asked.len() == 1)
                };
                if !ok {
                    bad.push(format!(
                        "{name} {id} again={again}: {status} asked {asked:?}: {}",
                        text.chars().take(260).collect::<String>()
                    ));
                }
            }
            bad
        }
    };
    let mut bad = Vec::new();
    // The protocol cache is intentionally bounded. Keep each batch below that
    // limit so another case's eviction is not mistaken for a routing failure.
    for batch in rounds.chunks(32) {
        let providers: serde_json::Map<String, Value> = batch.iter().map(|(_, _, stealth, id)| (id.clone(), json!({
            "name":id,"base_url":format!("http://{addr}/v1"),"protocol":"auto","stealth_mode":stealth,"stealth_protocol_retry":true,"keys":[id]}))).collect();
        let state = AppState::new(serde_json::from_value(json!({"default_provider":"none","max_retries":1,"notify_luna":false,"auto_failover":false,"log_proxy_events":false,"providers":providers})).unwrap());
        bad.extend(
            futures_util::stream::iter(batch)
                .map(|round| run(round, state.clone()))
                .buffer_unordered(32)
                .collect::<Vec<_>>()
                .await
                .concat(),
        );
    }
    assert!(rounds.len() > 600, "{}", rounds.len());
    assert!(
        bad.is_empty(),
        "{} of {} rounds:\n{}",
        bad.len(),
        rounds.len() * 2,
        bad.iter()
            .step_by(bad.len().div_ceil(25))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    server.abort();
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
