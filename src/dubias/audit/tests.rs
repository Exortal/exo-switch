use super::*;

#[test]
fn reported_model_changes_cannot_hide_between_missing_ids() {
    let mut known = String::new();
    assert!(stable_model(&mut known, ""));
    assert!(stable_model(&mut known, "first"));
    assert!(stable_model(&mut known, ""));
    assert!(stable_model(&mut known, "first"));
    assert!(!stable_model(&mut known, "second"));
    assert_eq!(known, "first");
}
use crate::app_settings::tests::{fresh_profile, isolated_at};
use axum::http::{HeaderMap, Uri};

#[test]
fn schedules_never_inherit_manual_costs() {
    let legacy: AutoVerify = serde_json::from_value(json!({"enabled":true})).unwrap();
    assert_eq!(legacy.pace(), Some(Pace::default()));
    assert!(AutoVerify::default().pace().is_none());
    let mut plan: AutoVerify =
        serde_json::from_value(json!({"enabled":true,"rounds":2,"audit":{"tools":1}})).unwrap();
    let pace = plan.pace().unwrap();
    assert_eq!(pace.rounds, 2);
    assert!(!pace.one_by_one);
    assert_eq!(pace.audit.extend_to, 0);
    plan.audit.extend_to = 5;
    assert_eq!(plan.pace().unwrap().audit.extend_to, 5);
    plan.audit.only = true;
    assert!(plan.pace().is_none());
    plan.audit.extend_to = 0;
    plan.watch.push(Target {
        pid: "removed".into(),
        model: "m".into(),
    });
    assert!(!plan.tidy(|_| false).enabled);
    assert_eq!(legacy.audit.execution, plan::Execution::Direct);
    assert_eq!(
        (
            legacy.audit.classify,
            legacy.audit.knowledge,
            legacy.audit.references
        ),
        (0, 0, 0)
    );
    for bad in [
        json!({"classify":3}),
        json!({"classify":21}),
        json!({"references":1}),
        json!({"knowledge":6}),
        json!({"concurrency":33}),
        json!({"rpm":6001}),
        json!({"wrapper":6}),
        json!({"behavior":6}),
        json!({"safety":6}),
        json!({"wrapper_tolerance":1001}),
        json!({"weights":{"tools":11}}),
    ] {
        assert!(!serde_json::from_value::<AuditPlan>(bad)
            .unwrap()
            .valid(3, 1));
    }
    assert!(
        serde_json::from_value::<AuditPlan>(json!({"only":true,"classify":4}))
            .unwrap()
            .valid(3, 1)
    );
    assert!(serde_json::from_value::<AuditPlan>(json!({"execution":"not-an-executable"})).is_err());
}

#[test]
fn unsupported_signatures_and_missing_token_counts_are_not_successes() {
    let signal = |v| thinking_signal(Api::Messages, &v, 0).0;
    assert_eq!(
        signal(json!({"content":[{"type":"text","signature":"other"}]})),
        "inconclusive"
    );
    assert_eq!(
        signal(json!({"content":[{"type":"thinking","signature":"   "}]})),
        "inconclusive"
    );
    assert_eq!(
        signal(json!({"content":[{"type":"thinking","signature":"data"},{"type":"thinking"}]})),
        "inconclusive"
    );
    assert_eq!(
        signal(json!({"content":[{"type":"thinking","signature":"data"}]})),
        "observed"
    );
    assert_eq!(
        input_tokens(
            Api::Messages,
            &json!({"usage":{"input_tokens":0,"cache_read_input_tokens":6,"cache_creation_input_tokens":4}})
        ),
        Some(10)
    );
    assert_eq!(
        input_tokens(
            Api::Messages,
            &json!({"usage":{"input_tokens":1,"cache_read_input_tokens":u64::MAX}})
        ),
        None
    );
    assert_eq!(
        input_tokens(Api::Messages, &json!({"usage":{"prompt_tokens":7}})),
        None
    );
    assert!(cutoff("2026-01"));
    assert!(!cutoff("2026-13"));
}

fn tool_reply(api: Api, body: &Value) -> Value {
    let tool = &body["tools"][0];
    let args = match api {
        Api::Chat => {
            assert_eq!(
                body["tool_choice"]["function"]["name"],
                "report_probe_status"
            );
            &tool["function"]["parameters"]
        }
        Api::Messages => {
            assert_eq!(body["tool_choice"]["type"], "tool");
            &tool["input_schema"]
        }
        Api::Responses => {
            assert_eq!(body["tool_choice"]["type"], "function");
            &tool["parameters"]
        }
        Api::Gemini => {
            assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "ANY");
            &tool["functionDeclarations"][0]["parameters"]
        }
    };
    let input = json!({"nonce":args["properties"]["nonce"]["enum"][0],"status":"ready"});
    assert!(input["nonce"].is_string());
    let name = "report_probe_status";
    match api {
        Api::Chat => {
            json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{"id":"id-1","type":"function","function":{"name":name,"arguments":input.to_string()}}]}}]})
        }
        Api::Messages => {
            json!({"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","id":"id-1","name":name,"input":input}]})
        }
        Api::Responses => {
            json!({"status":"completed","output":[{"type":"function_call","call_id":"id-1","name":name,"arguments":input.to_string()}]})
        }
        Api::Gemini => {
            json!({"candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"thoughtSignature":"private-signature","functionCall":{"id":"id-1","name":name,"args":input}}]}}]})
        }
    }
}

fn receipt(api: Api, body: &Value) -> String {
    let result = match api {
        Api::Chat => {
            assert_eq!(body["messages"][2]["tool_call_id"], "id-1");
            &body["messages"][2]["content"]
        }
        Api::Messages => {
            assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "id-1");
            &body["messages"][2]["content"][0]["content"]
        }
        Api::Responses => {
            assert_eq!(body["input"][2]["call_id"], "id-1");
            &body["input"][2]["output"]
        }
        Api::Gemini => {
            assert_eq!(
                body["contents"][1]["parts"][0]["thoughtSignature"],
                "private-signature"
            );
            let result = &body["contents"][2]["parts"][0]["functionResponse"];
            assert_eq!(result["id"], "id-1");
            return result["response"]["receipt"].as_str().unwrap().into();
        }
    };
    serde_json::from_str::<Value>(result.as_str().unwrap()).unwrap()["receipt"]
        .as_str()
        .unwrap()
        .into()
}

async fn fixture(uri: Uri, headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    assert!(headers["user-agent"].to_str().unwrap().starts_with("curl/"));
    assert_eq!(headers["accept"], "application/json");
    let path = uri.path();
    let api = if path.ends_with("/messages/count_tokens") {
        Api::Messages
    } else if path.ends_with("/responses/input_tokens") {
        Api::Responses
    } else {
        Api::endpoint(path)
    };
    match api {
        Api::Messages => {
            assert_eq!(headers["x-api-key"], "fixture-only");
            assert_eq!(headers["anthropic-version"], "2023-06-01");
        }
        Api::Gemini => assert_eq!(headers["x-goog-api-key"], "fixture-only"),
        _ => assert_eq!(headers["authorization"], "Bearer fixture-only"),
    }
    if path.ends_with("_tokens") || path.ends_with(":countTokens") {
        assert!(body.to_string().contains("0123456789"));
        assert!(body.get("max_tokens").is_none());
        return Json(json!({"input_tokens":15,"totalTokens":15}));
    }
    let request = body.to_string();
    let text = if !body["tools"].is_null() {
        if !request.contains("id-1") {
            return Json(tool_reply(api, &body));
        }
        receipt(api, &body)
    } else if request.contains("remainders") {
        if api == Api::Messages {
            assert_eq!(body["thinking"]["type"], "adaptive");
        }
        "366".into()
    } else if request.contains("knowledge cutoff") {
        "2025-01".into()
    } else if request.contains("model identifier") {
        "fixture-only".into()
    } else if request.contains("Mississippi") {
        r#"[4,"Thursday",0.875,97,"tocirpa"]"#.into()
    } else if request.contains("random animal") {
        "Hawk".into()
    } else if request.contains("two fields") {
        let id = request
            .split("string ")
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap();
        json!({"ready":true,"id":id}).to_string()
    } else {
        "OK".into()
    };
    let input = if request.contains("0123456789") {
        15
    } else {
        7
    };
    Json(match api {
        Api::Messages => {
            json!({"role":"assistant","content":[{"type":"thinking","signature":"private-signature"},{"type":"text","text":text}],"stop_reason":"end_turn","usage":{"input_tokens":input-5,"cache_read_input_tokens":5}})
        }
        Api::Gemini => {
            json!({"candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"text":text,"thoughtSignature":"private-signature"}]}}],"usageMetadata":{"promptTokenCount":input}})
        }
        Api::Chat => {
            json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":text}}],"usage":{"prompt_tokens":input,"completion_tokens_details":{"reasoning_tokens":7}}})
        }
        Api::Responses => {
            json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":text}]}],"usage":{"input_tokens":input,"output_tokens_details":{"reasoning_tokens":7}}})
        }
    })
}

#[test]
fn native_audits_without_detector_or_live_accounts() {
    isolated_at(
        "dubias::audit::tests::native_audits_without_detector_or_live_accounts",
        || {
            fresh_profile();
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(check_native());
        },
    );
}

async fn check_native() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, Router::new().fallback(post(fixture))).await });
    for protocol in ["chat_completions", "anthropic", "responses", "gemini"] {
        let cfg = json!({"initialized":true,"providers":{"p":{
            "name":"Provider", "base_url":url,"protocol":protocol,"keys":["fixture-only"]
        }}});
        let state = AppState::new(serde_json::from_value(cfg).unwrap());
        let req = serde_json::from_value(json!({"targets":[{"pid":"p","model":"m"}],
            "audit":{"agent":"curl","only":true,"tools":1,"tokenizer":1,"thinking":1,"extended":1}
        }))
        .unwrap();
        assert_eq!(api_run(State(state), Json(req)).await["ok"], true);
        tokio::time::timeout(Duration::from_secs(8), async {
            while hub().run.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let r = hub().history[0].clone();
        assert_eq!(r.verdict, "audit");
        assert!(r.rounds.is_empty());
        let rows = &r.checks;
        assert_eq!(rows.len(), 8, "{protocol}: {rows:?}");
        assert_eq!(
            rows.iter().map(|r| r.requests).sum::<usize>(),
            if protocol == "chat_completions" {
                10
            } else {
                11
            }
        );
        assert_eq!(rows[1].tokenizer_delta, Some(8));
        assert_eq!(rows[0].state, "pass", "{rows:?}");
        assert_eq!(
            rows[1].state,
            if protocol == "chat_completions" {
                "observed"
            } else {
                "pass"
            }
        );
        assert_eq!(rows[2].state, "observed");
        assert_eq!(rows[3].state, "inconclusive");
        assert_eq!(rows[4].note, "Self-report: 2025-01");
        assert_eq!(rows[5].state, "pass");
        assert_eq!(rows[6].note, "hawk");
        assert_eq!(rows[6].choice_history, ["hawk × 1"]);
        assert_eq!(rows[7].state, "pass");
        let stored = serde_json::to_string(&r).unwrap();
        assert!(!stored.contains("private-signature") && !stored.contains("fixture-only"));
    }
}

#[test]
fn review_deltas_and_reuse_only_on_the_same_target() {
    let c = pelican::Challenge::new();
    let drawing = c.read("<svg><circle r='2'/></svg>").unwrap();
    let control = Record {
        pid: "a".into(),
        model: "m".into(),
        endpoint_hash: "one".into(),
        checks: vec![
            Observation {
                pass: 1,
                protocol: "Messages".into(),
                tokenizer_delta: Some(10),
                state: "pass".into(),
                ..Default::default()
            },
            Observation {
                pass: 1,
                artwork: Some(drawing),
                state: "pass".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut next = control.clone();
    next.checks[0].tokenizer_delta = Some(11);
    next.endpoint_hash = "two".into();
    compare_history(&mut next, std::slice::from_ref(&control));
    assert!(next.checks.iter().all(|c| c.state == "pass"));
    next.endpoint_hash = "one".into();
    compare_history(&mut next, std::slice::from_ref(&control));
    assert!(next.checks.iter().all(|c| c.state == "attention"));
    assert!(next.checks[0].note.contains("+10"));
    assert!(next.checks[1].note.contains("Identical SVG"));
    let mut same = control.clone();
    same.checks.push(control.checks[1].clone());
    compare_history(&mut same, &[]);
    assert!(same.checks[1..].iter().all(|c| c.state == "attention"));
    assert!(control.checks.iter().all(|c| c.state == "pass"));
}

#[test]
fn stopped_schedule_and_rate_limits_halt_the_batch() {
    isolated_at(
        "dubias::audit::tests::stopped_schedule_and_rate_limits_halt_the_batch",
        || {
            fresh_profile();
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(check_halt());
        },
    );
}

async fn check_halt() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let cfg = json!({"initialized":true,"dubias":{"enabled":true,"audit":{"only":true,"extended":3}},
        "providers":{"p":{"name":"Example","base_url":url,"protocol":"anthropic","keys":["fixture-only"]}}});
    let state = AppState::new(serde_json::from_value(cfg).unwrap());
    let cfg = state.config_snapshot();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = requests.clone();
    let handler = move || {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async { (axum::http::StatusCode::TOO_MANY_REQUESTS, "fixture-only") }
    };
    tokio::spawn(async move { axum::serve(listener, Router::new().fallback(post(handler))).await });
    let mut record = Record {
        auto: true,
        pid: "p".into(),
        model: "m".into(),
        ..Default::default()
    };
    let stop = stopper(false).subscribe();
    run(
        &state,
        &cfg,
        &mut record,
        cfg.dubias.audit,
        &stop,
        &throttle::Control::new("p", &cfg.providers["p"], cfg.dubias.audit),
    )
    .await;
    assert_eq!(record.checks.len(), 1);
    assert!(record.checks[0].note.contains("429"));
    assert!(!record.checks[0].note.contains("fixture-only"));
    state.update_config(|c| c.dubias.enabled = false);
    run(
        &state,
        &cfg,
        &mut record,
        cfg.dubias.audit,
        &stop,
        &throttle::Control::new("p", &cfg.providers["p"], cfg.dubias.audit),
    )
    .await;
    record.auto = false;
    stopper(false).send_modify(|n| *n += 1);
    run(
        &state,
        &cfg,
        &mut record,
        cfg.dubias.audit,
        &stop,
        &throttle::Control::new("p", &cfg.providers["p"], cfg.dubias.audit),
    )
    .await;
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 4);
}
