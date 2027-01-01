//! How many requests Dubias sends, and at what pace, against a fake provider.

use super::*;
use crate::app_settings::tests::{fresh_profile, isolated_at};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[derive(Default)]
struct Seen {
    now: AtomicUsize,
    most: AtomicUsize,
    models: Mutex<Vec<String>>,
}

/// Answers every model with its own name. "broken" is refused.
async fn provider(seen: Arc<Seen>) -> String {
    let reply = move |Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let model = body["model"].as_str().unwrap_or_default().to_string();
            seen.most
                .fetch_max(seen.now.fetch_add(1, SeqCst) + 1, SeqCst);
            tokio::time::sleep(Duration::from_millis(150)).await;
            seen.now.fetch_sub(1, SeqCst);
            seen.models.lock().unwrap().push(model.clone());
            let status = if model == "broken" { 401 } else { 200 };
            let part = json!({ "model": model, "choices": [{ "delta": { "content": format!("1, 2, {model}") } }] });
            (
                axum::http::StatusCode::from_u16(status).unwrap(),
                [("content-type", "text/event-stream")],
                format!("data: {part}\n\ndata: [DONE]\n\n"),
            )
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/chat/completions", post(reply)),
        )
        .await
    });
    url
}

fn exo(url: &str) -> Arc<AppState> {
    fresh_profile();
    let one = |name: &str| json!({ "name": name, "base_url": url, "protocol": "chat_completions", "keys": ["fixture-only"] });
    AppState::new(serde_json::from_value(json!({ "initialized": true, "providers": { "a": one("One"), "b": one("Two"), "c": one("Three") } })).unwrap())
}

fn run(name: &str, body: fn()) {
    isolated_at(&format!("dubias::run_tests::{name}"), body);
}

fn wait<T>(work: impl std::future::Future<Output = T>) -> T {
    let limit = async {
        tokio::time::timeout(Duration::from_secs(20), work)
            .await
            .expect("took too long")
    };
    tokio::runtime::Runtime::new().unwrap().block_on(limit)
}

#[test]
fn sends_as_many_prompts_as_chosen() {
    run("sends_as_many_prompts_as_chosen", || {
        wait(async {
            for (prompts, one_by_one, together) in [
                (1, false, 1),
                (2, false, 2),
                (3, false, 3),
                (9, false, 9),
                (3, true, 1),
                (2, true, 1),
            ] {
                let seen = Arc::new(Seen::default());
                let state = exo(&provider(seen.clone()).await);
                let entry = state.config_snapshot().providers["a"].clone();
                let mut r = Record {
                    pid: "a".into(),
                    model: "m".into(),
                    ..Default::default()
                };
                let stop = stopper(false).subscribe();
                assert!(gather(
                    &state,
                    &state.config_snapshot(),
                    &entry,
                    &mut r,
                    Pace {
                        prompts,
                        one_by_one,
                        ..Default::default()
                    },
                    &stop,
                    &throttle::Control::new(
                        "a",
                        &entry,
                        AuditPlan {
                            concurrency: if one_by_one { 1 } else { prompts as u8 },
                            ..Default::default()
                        }
                    )
                )
                .await
                .is_some());
                assert_eq!(seen.models.lock().unwrap().len(), prompts);
                assert_eq!(
                    seen.most.load(SeqCst),
                    together,
                    "{prompts} prompts, one by one: {one_by_one}"
                );
                assert_eq!(
                    r.samples
                        .iter()
                        .filter(|s| s.state == "done" && s.numbers == [1, 2])
                        .count(),
                    prompts
                );
            }
        });
    });
}

#[test]
fn invalid_round_plans_never_queue_prompts() {
    run("invalid_round_plans_never_queue_prompts", || {
        wait(async {
            let seen = Arc::new(Seen::default());
            let state = exo(&provider(seen.clone()).await);
            for (prompts, rounds) in [(1, 3), (2, 5), (3, 0), (3, 4), (3, 6), (4, 5)] {
                let req = serde_json::from_value(json!({"targets":[{"pid":"a","model":"m"}], "prompts":prompts, "rounds":rounds})).unwrap();
                let Json(result) = api_run(State(state.clone()), Json(req)).await;
                assert_eq!(result["ok"], false);
            }
            for audit in [
                json!({"threshold":49}),
                json!({"agreement":50}),
                json!({"extend_to":11}),
                json!({"only":true}),
                json!({"tools":6}),
                json!({"trigger":0}),
                json!({"concurrency":33}),
                json!({"rpm":6001}),
            ] {
                let req = serde_json::from_value(
                    json!({"targets":[{"pid":"a","model":"m"}],"audit":audit}),
                )
                .unwrap();
                assert_eq!(api_run(State(state.clone()), Json(req)).await["ok"], false);
            }
            assert!(hub().queue.is_empty());
            assert!(hub().run.is_none());
            assert!(seen.models.lock().unwrap().is_empty());
        });
    });
}

#[test]
#[ignore = "requires a local EXO_DUBIAS_DATA directory"]
fn three_rounds_against_a_loopback_replay() {
    run("three_rounds_against_a_loopback_replay", || {
        let dir = std::fs::canonicalize(std::env::var_os("EXO_DUBIAS_DATA").unwrap()).unwrap();
        let detector = Detector::load(&LoadOptions {
            sources: vec![dir.to_str().unwrap().to_owned()],
            ..Default::default()
        })
        .unwrap();
        wait(async {
            let calls = Arc::new(AtomicUsize::new(0));
            let log = calls.clone();
            let provider = Router::new().route(
                "/v1/chat/completions",
                post(move || {
                    let n = log.fetch_add(1, SeqCst);
                    async move {
                        let numbers = (1..=340)
                            .map(|i| i.to_string())
                            .collect::<Vec<_>>()
                            .join(",");
                        Json(json!({"model": if n == 5 { "m-mini" } else { "m" },
                        "usage":{"prompt_tokens":30,"completion_tokens":500},
                        "choices":[{"message":{"content":numbers},"finish_reason":"stop"}]}))
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let state = exo(&format!("http://{}/v1", listener.local_addr().unwrap()));
            tokio::spawn(async move { axum::serve(listener, provider).await });
            let cfg = state.config_snapshot();
            let mut report = Record {
                kind: "verify".into(),
                pid: "a".into(),
                model: "m".into(),
                ..Default::default()
            };
            assert!(
                verify(
                    &state,
                    Arc::new(detector),
                    &cfg,
                    &mut report,
                    Pace {
                        rounds: 3,
                        ..Default::default()
                    },
                    (
                        &stopper(false).subscribe(),
                        &throttle::Control::new("a", &cfg.providers["a"], AuditPlan::default())
                    )
                )
                .await
            );
            assert_eq!(calls.load(SeqCst), 9);
            assert_eq!(report.verdict, "mixed");
            assert!(report.percent.is_none());
            assert_eq!(report.rounds.len(), 3);
            assert_eq!(report.samples.len(), 9);
            assert!(report
                .samples
                .iter()
                .all(|s| s.repeated && s.usage.output == 500 && s.protocol == "Chat Completions"));
            assert!(report.rounds.iter().all(|r| r.verdict == "unsure"));
            assert_eq!(
                report
                    .samples
                    .iter()
                    .filter(|s| s.reported == "m-mini")
                    .count(),
                1
            );
        });
    });
}

#[test]
#[ignore = "requires the December 22 EXO_DUBIAS_DATA and EXO_DUBIAS_HOLDOUT fixtures"]
fn one_extension_then_replay_exclusion() {
    run("one_extension_then_replay_exclusion", || {
        use std::io::{BufRead, BufReader};
        let dir = std::fs::canonicalize(std::env::var_os("EXO_DUBIAS_DATA").unwrap()).unwrap();
        let detector = Detector::load(&LoadOptions {
            sources: vec![dir.to_str().unwrap().to_owned()],
            ..Default::default()
        })
        .unwrap();
        let file = std::fs::File::open(std::env::var_os("EXO_DUBIAS_HOLDOUT").unwrap()).unwrap();
        let mut samples = std::collections::BTreeMap::new();
        for line in BufReader::new(file).lines() {
            let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
            if row["model"] == "claude-fable-5"
                && row["group_id"] == "group-1"
                && row["status"] == "accepted"
            {
                // Below the shortest generated challenge so the scored input is deterministic.
                let numbers = capped(row["text"].as_str().unwrap(), 290);
                samples.insert(
                    row["challenge_id"].to_string(),
                    numbers
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
        }
        let samples = Arc::new(samples.into_values().collect::<Vec<_>>());
        assert_eq!(samples.len(), PROMPTS);
        wait(async {
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let respond = move |headers: axum::http::HeaderMap| {
                assert!(headers["user-agent"].to_str().unwrap().starts_with("curl/"));
                let i = seen.fetch_add(1, SeqCst);
                let text = samples[i % PROMPTS].clone();
                let choice = json!({"message":{"content":text},"finish_reason":"stop"});
                async move { Json(json!({"choices":[choice]})) }
            };
            let router = Router::new().route("/v1/chat/completions", post(respond));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let state = exo(&format!("http://{}/v1", listener.local_addr().unwrap()));
            tokio::spawn(async move { axum::serve(listener, router).await });
            let cfg = state.config_snapshot();
            let mut record = Record {
                kind: "verify".into(),
                pid: "a".into(),
                model: "gpt-5.4".into(),
                ..Default::default()
            };
            let pace = Pace {
                audit: AuditPlan {
                    agent: Agent::Curl,
                    extend_to: 3,
                    ..Default::default()
                },
                one_by_one: true,
                ..Default::default()
            };
            assert!(
                verify(
                    &state,
                    Arc::new(detector),
                    &cfg,
                    &mut record,
                    pace,
                    (
                        &stopper(false).subscribe(),
                        &throttle::Control::new("a", &cfg.providers["a"], pace.plan())
                    )
                )
                .await
            );
            assert_eq!(record.initial_rounds, 1);
            assert_eq!(record.planned_rounds, 3, "{}", record.note);
            assert_eq!(calls.load(SeqCst), 9);
            assert_eq!(record.verdict, "unsure");
            assert!(record.samples.iter().all(|s| s.repeated));
        });
    });
}

#[test]
fn stopping_sends_no_more_prompts() {
    run("stopping_sends_no_more_prompts", || {
        wait(async {
            let seen = Arc::new(Seen::default());
            let state = exo(&provider(seen.clone()).await);
            let entry = state.config_snapshot().providers["a"].clone();
            let mut r = Record {
                pid: "a".into(),
                model: "m".into(),
                ..Default::default()
            };
            let stop = stopper(false).subscribe();
            let cfg = state.config_snapshot();
            let halt = async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                stopper(false).send_modify(|n| *n += 1);
            };
            let control = throttle::Control::new(
                "a",
                &entry,
                AuditPlan {
                    concurrency: 1,
                    ..Default::default()
                },
            );
            let (finished, _) = tokio::join!(
                gather(
                    &state,
                    &cfg,
                    &entry,
                    &mut r,
                    Pace {
                        prompts: 3,
                        one_by_one: true,
                        ..Default::default()
                    },
                    &stop,
                    &control
                ),
                halt
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(finished.is_none());
            assert!(
                seen.models.lock().unwrap().len() <= 1,
                "prompts went out after Stop"
            );
        });
    });
}

#[test]
fn provider_budgets_parallelize_checks_and_recover_from_lower_caps() {
    run(
        "provider_budgets_parallelize_checks_and_recover_from_lower_caps",
        || {
            wait(async {
                use axum::response::IntoResponse;
                for (cap, provider_cap) in [(1, 8), (8, 2), (0, 3)] {
                    let seen = Arc::new(Seen::default());
                    let calls = Arc::new(AtomicUsize::new(0));
                    let throttles = Arc::new(AtomicUsize::new(0));
                    let (s, n, rejects) = (seen.clone(), calls.clone(), throttles.clone());
                    let handler = move || {
                        let (s, n, rejects) = (s.clone(), n.clone(), rejects.clone());
                        async move {
                            n.fetch_add(1, SeqCst);
                            let active = s.now.fetch_add(1, SeqCst) + 1;
                            s.most.fetch_max(active, SeqCst);
                            if active > provider_cap {
                                s.now.fetch_sub(1, SeqCst);
                                rejects.fetch_add(1, SeqCst);
                                return (
                                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                                    [("retry-after", "0")],
                                    "fixture-only secret",
                                )
                                    .into_response();
                            }
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            s.now.fetch_sub(1, SeqCst);
                            Json(json!({"model":"m","choices":[{"finish_reason":"stop","message":{"content":"hawk"}}]})).into_response()
                        }
                    };
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let state = exo(&format!("http://{}/v1", listener.local_addr().unwrap()));
                    let server = tokio::spawn(async move {
                        axum::serve(listener, Router::new().fallback(post(handler))).await
                    });
                    let cfg = state.config_snapshot();
                    let plan = AuditPlan {
                        only: true,
                        extended: 3,
                        concurrency: cap,
                        ..Default::default()
                    };
                    let control = throttle::Control::new("a", &cfg.providers["a"], plan);
                    let mut record = Record {
                        pid: "a".into(),
                        model: "m".into(),
                        audit: Some(plan),
                        ..Default::default()
                    };
                    audit::run(
                        &state,
                        &cfg,
                        &mut record,
                        plan,
                        &stopper(false).subscribe(),
                        &control,
                    )
                    .await;
                    let report = control.report();
                    assert_eq!(record.checks.len(), 15, "cap {cap}: {}", record.note);
                    assert_eq!(report.requests, calls.load(SeqCst));
                    assert_eq!(
                        serde_json::to_value(&record.checks)
                            .unwrap()
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|r| r["requests"].as_u64().unwrap())
                            .sum::<u64>(),
                        report.requests as u64
                    );
                    assert_eq!(report.throttles, throttles.load(SeqCst));
                    assert_eq!(report.requests - report.throttles, 15);
                    assert!(!serde_json::to_string(&record)
                        .unwrap()
                        .contains("fixture-only"));
                    if cap == 1 {
                        assert_eq!(seen.most.load(SeqCst), 1);
                    } else {
                        assert!(seen.most.load(SeqCst) > 1);
                    }
                    if cap == 8 {
                        assert!(report.throttles > 0);
                    }
                    if cap > 0 {
                        assert!(report.peak <= usize::from(cap));
                    }
                    assert!(
                        report.effective
                            <= if cap == 0 {
                                throttle::MAX
                            } else {
                                usize::from(cap)
                            }
                    );
                    server.abort();
                    hub().run = None;
                }
            });
        },
    );
}

#[test]
fn disabling_a_schedule_while_it_waits_does_not_send_a_prompt() {
    run(
        "disabling_a_schedule_while_it_waits_does_not_send_a_prompt",
        || {
            wait(async {
                let seen = Arc::new(Seen::default());
                let state = exo(&provider(seen.clone()).await);
                state.update_config(|c| c.dubias.enabled = true);
                let cfg = state.config_snapshot();
                let entry = &cfg.providers["a"];
                let control = throttle::Control::new(
                    "a",
                    entry,
                    AuditPlan {
                        concurrency: 1,
                        ..Default::default()
                    },
                );
                let stop = stopper(false).subscribe();
                let held = control.acquire(&stop).await.unwrap();
                let question = Question {
                    entry,
                    model: "m",
                    prompt: "OK",
                    max: 16,
                };
                let extra = Extra {
                    control: Some(control.clone()),
                    schedule: Some(cfg.dubias.clone()),
                    ..Default::default()
                };
                let request = ask(&state, "a", question, extra, stop.clone(), |_| {});
                let disable = async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    state.update_config(|c| c.dubias.enabled = false);
                    drop(held);
                };
                let (result, _) = tokio::join!(request, disable);
                assert!(result.is_err());
                assert_eq!(seen.most.load(SeqCst), 0);
            });
        },
    );
}

async fn compare(state: &Arc<AppState>, against: Value) -> Value {
    let req = serde_json::from_value(
        json!({ "pid": "a", "model": "first", "prompt": "Draw", "against": against }),
    )
    .unwrap();
    api_ask(State(state.clone()), Json(req)).await.0
}

#[test]
fn compares_several_providers_with_one_prompt() {
    run("compares_several_providers_with_one_prompt", || {
        wait(async {
            let seen = Arc::new(Seen::default());
            let state = exo(&provider(seen.clone()).await);
            let side = |pid: &str, model: &str| json!({ "pid": pid, "model": model });
            assert_eq!(
                compare(&state, json!([side("gone", "m")])).await["ok"],
                false
            );
            assert_eq!(compare(&state, json!([side("b", " ")])).await["ok"], false);
            assert_eq!(
                compare(&state, json!(vec![side("b", "m"); MAX_RIVALS + 1])).await["ok"],
                false
            );
            assert!(
                seen.models.lock().unwrap().is_empty(),
                "a refused test must not cost anything"
            );

            // One that fails doesn't take the others down, and everyone keeps their own answer.
            let d = compare(
                &state,
                json!([side("b", "second"), side("c", "broken"), side("b", "third")]),
            )
            .await;
            assert_eq!(
                (&d["ok"], d["record"]["rivals"].as_array().unwrap().len()),
                (&json!(true), 3)
            );
            assert_eq!(
                compare(&state, json!([])).await["message"],
                "One prompt is still running."
            );
            while hub().ask.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let r = hub().history[0].clone();
            let all: Vec<_> = std::iter::once(&r)
                .chain(&r.rivals)
                .map(|x| (x.provider.as_str(), x.verdict.as_str(), x.output.as_str()))
                .collect();
            assert_eq!(
                all,
                [
                    ("One", "done", "1, 2, first"),
                    ("Two", "done", "1, 2, second"),
                    ("Three", "failed", ""),
                    ("Two", "done", "1, 2, third")
                ]
            );
            assert!(!r.rivals[1].note.is_empty());
            // And it is there after a restart.
            let mut again = Hub {
                engine: Engine::default(),
                queue: VecDeque::new(),
                run: None,
                ask: None,
                history: Vec::new(),
                loaded: false,
                last_id: 0,
            };
            again.read();
            assert_eq!(again.history[0].rivals.len(), 3);
        });
    });
}
