use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn launcher_headers_exclude_shell_and_node_shims() {
    for header in [*b"#! /", *b"#!/b", *b"#!/u", *b"// n", *b"@ech"] {
        assert!(!native_header(header));
    }
    for header in [
        [0x7f, b'E', b'L', b'F'],
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xca, 0xfe, 0xba, 0xbe],
        [0xca, 0xfe, 0xba, 0xbf],
    ] {
        assert!(native_header(header));
    }
}

async fn fixture_bridge(
    status: StatusCode,
    count: bool,
) -> (Arc<Bridge>, Arc<AtomicUsize>, Server, Server, String) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let handler = move |headers: HeaderMap, Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["authorization"], "Bearer fixture-upstream-only");
            assert_eq!(headers["user-agent"], "fixture-client/1.0");
            if count {
                assert!(body.get("stream").is_none());
            }
            if status == StatusCode::ACCEPTED {
                std::future::pending::<()>().await;
            }
            if status != StatusCode::OK {
                return (status, "fixture-upstream-only secret error").into_response();
            }
            Json(if count { json!({"input_tokens":19}) } else { json!({"model":"fixture-model","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"fixture answer"}]}],"usage":{"input_tokens":19,"output_tokens":2}}) }).into_response()
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/responses", listener.local_addr().unwrap());
    let upstream = Server(
        tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(post(handler)))
                .await
                .unwrap();
        }),
        None,
    );
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "authorization",
        "Bearer fixture-upstream-only".parse().unwrap(),
    );
    let (cancel, cancelled) = watch::channel(false);
    let bridge = Arc::new(Bridge {
        client: reqwest::Client::new(),
        url: upstream_url,
        headers,
        body: json!({"model":"fixture-model","input":[],"max_output_tokens":256}),
        api: Api::Responses,
        execution: Execution::Curl,
        count,
        key: "fixture-bridge-only".into(),
        used: AtomicBool::new(false),
        captured: Mutex::new(None),
        cancel: cancelled,
        control: None,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/fixture-bridge-only/request",
        listener.local_addr().unwrap()
    );
    let app = Router::new()
        .fallback(get(page).post(request))
        .layer(DefaultBodyLimit::max(1 << 20))
        .with_state(bridge.clone());
    let server = Server(
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
        Some(cancel),
    );
    (bridge, calls, upstream, server, url)
}

#[tokio::test]
async fn bridge_requires_key_preserves_status_and_never_exposes_provider_error() {
    for status in [
        StatusCode::OK,
        StatusCode::UNAUTHORIZED,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let (bridge, calls, _upstream, _server, url) = fixture_bridge(status, false).await;
        let client = reqwest::Client::new();
        let denied = client.post(&url).json(&json!({})).send().await.unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let response = client
            .post(&url)
            .header("x-exo-audit", "fixture-bridge-only")
            .header("user-agent", "fixture-client/1.0")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert!(!response
            .text()
            .await
            .unwrap()
            .contains("fixture-upstream-only"));
        let captured = bridge.captured.lock().unwrap().take().unwrap();
        if status == StatusCode::OK {
            assert_eq!(captured.unwrap().1.text, "fixture answer");
        } else {
            let error = captured.unwrap_err();
            assert!(
                matches!(error, Error::Http(n) if n == status.as_u16())
                    || matches!(error, Error::Limited(r) if r.code == status.as_u16())
            );
        }
        let retry = client
            .post(&url)
            .header("x-exo-audit", "fixture-bridge-only")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(retry.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn native_count_has_no_generation_fields() {
    let (bridge, _, _upstream, _server, url) = fixture_bridge(StatusCode::OK, true).await;
    let response = reqwest::Client::new()
        .post(url)
        .header("x-exo-audit", "fixture-bridge-only")
        .header("user-agent", "fixture-client/1.0")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        bridge.captured.lock().unwrap().take().unwrap().unwrap().0["input_tokens"],
        19
    );
}

#[tokio::test]
async fn dropping_bridge_cancels_an_inflight_provider_read() {
    let (bridge, calls, _upstream, server, url) = fixture_bridge(StatusCode::ACCEPTED, false).await;
    let request = tokio::spawn(async move {
        reqwest::Client::new()
            .post(url)
            .header("x-exo-audit", "fixture-bridge-only")
            .header("user-agent", "fixture-client/1.0")
            .json(&json!({}))
            .send()
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(server);
    let result = tokio::time::timeout(Duration::from_secs(2), request)
        .await
        .unwrap()
        .unwrap();
    if let Ok(response) = result {
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    }
    let captured = bridge.captured.lock().unwrap().take().unwrap();
    assert_eq!(captured.unwrap_err(), Error::Transport);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Executes only the installed binary against loopback synthetic providers.
/// No real credentials, homes, model calls or client profiles are used.
#[tokio::test]
#[ignore = "requires EXO_DUBIAS_TEST_CLIENTS=1 and installed local clients"]
async fn installed_clients_complete_against_loopback_only() {
    assert_eq!(std::env::var("EXO_DUBIAS_TEST_CLIENTS").as_deref(), Ok("1"));
    for execution in [
        Execution::Curl,
        Execution::Chromium,
        Execution::Codex,
        Execution::Claude,
    ] {
        let (program, version) = discover(execution)
            .await
            .unwrap_or_else(|e| panic!("{execution:?}: {e}"));
        eprintln!(
            "Testing {execution:?}: {} ({version})",
            program.file_name().unwrap().to_string_lossy()
        );
        let api = if execution == Execution::Claude {
            Api::Messages
        } else {
            Api::Responses
        };
        let handler = move |Json(body): Json<Value>| async move {
            assert_eq!(body["model"], "fixture-model");
            assert_ne!(body["stream"], true);
            if execution.harness() {
                assert!(body.get("tools").is_none());
            }
            Json(if api == Api::Messages {
                json!({"id":"msg_fixture","type":"message","role":"assistant","model":"fixture-model","content":[{"type":"text","text":"EXO_FIXTURE_OK"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":19,"output_tokens":5}})
            } else {
                json!({"id":"resp_fixture","object":"response","model":"fixture-model","created_at":1800000000,"status":"completed","output":[{"id":"msg_fixture","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"EXO_FIXTURE_OK","annotations":[]}]}],"usage":{"input_tokens":19,"output_tokens":5,"total_tokens":24}})
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/test", listener.local_addr().unwrap());
        let _server = Server(
            tokio::spawn(async move {
                axum::serve(listener, Router::new().fallback(post(handler)))
                    .await
                    .unwrap();
            }),
            None,
        );
        let (_, reply) = send(Request {
            control: None,
            execution,
            client: &reqwest::Client::new(),
            url,
            headers: HeaderMap::new(),
            api,
            body: json!({"model":"fixture-model","max_output_tokens":256,"max_tokens":256}),
            prompt: "Reply exactly EXO_FIXTURE_OK. Do not call tools.",
            count: false,
        })
        .await
        .unwrap_or_else(|e| panic!("{execution:?}: {e}"));
        assert_eq!(reply.text.trim(), "EXO_FIXTURE_OK", "{execution:?}");
    }
}
