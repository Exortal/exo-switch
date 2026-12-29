//! Sends requests the way the apps do, through Exo, to fake providers that each
//! speak another format, and checks which provider got what.

use super::models::set;
use super::tests::{fresh_profile, isolated};
use super::*;
use crate::config::ProxyConfig;
use crate::proxy::AppState;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
struct Call {
    path: String,
    key: String,
    model: String,
    /// The thinking level, however this format writes it.
    effort: Option<String>,
}

type Calls = Arc<Mutex<Vec<Call>>>;

/// Answers in the format of the path it was asked at. Provider "down" always fails.
async fn provider(
    State(calls): State<Calls>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: String,
) -> Response {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let bearer = header("authorization").and_then(|v| v.strip_prefix("Bearer "));
    let key = bearer
        .or(header("x-api-key"))
        .or(header("x-goog-api-key"))
        .unwrap_or_default()
        .to_string();
    let body: Value = serde_json::from_str(&body).unwrap_or_default();
    let model = body["model"].as_str().unwrap_or_default().to_string();
    let path = uri.path().to_string();
    let effort = body["reasoning_effort"]
        .as_str()
        .or(body["reasoning"]["effort"].as_str())
        .or(body["output_config"]["effort"].as_str())
        .map(str::to_string);
    calls.lock().unwrap().push(Call {
        path: path.clone(),
        key: key.clone(),
        model: model.clone(),
        effort: effort.clone(),
    });
    let refused = match (model.as_str(), effort.as_deref()) {
        ("up-to-high", Some("xhigh" | "max")) => {
            Some("Invalid value 'xhigh' for reasoning_effort. Use low, medium or high.")
        }
        ("no-thinking", Some(_)) => Some("Unsupported parameter: reasoning_effort"),
        ("always-fails", _) => Some("The prompt is wrong."),
        _ => None,
    };
    if let Some(why) = refused {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": { "message": why } })),
        )
            .into_response();
    }
    if headers.keys().any(|k| k.as_str().starts_with("x-exo-")) {
        return (StatusCode::BAD_REQUEST, "internal header forwarded").into_response();
    }
    if path.starts_with("/v1beta/openai/") {
        assert_eq!(bearer, Some("key-main"));
        assert!(header("x-goog-api-key").is_none());
        assert!(header("x-api-key").is_none());
    }
    if key == "key-responses-only" && !path.ends_with("/responses") {
        return (StatusCode::NOT_FOUND, "unsupported endpoint").into_response();
    }
    if key == "key-responses-only" && path.ends_with("/responses") {
        assert!(bearer.is_some());
        assert!(header("x-goog-api-key").is_none());
        assert!(header("x-api-key").is_none());
        assert!(header("anthropic-version").is_none());
    }
    if key == "key-late" {
        tokio::time::sleep(std::time::Duration::from_millis(3200)).await;
        return (StatusCode::FORBIDDEN, "account denied").into_response();
    }
    if let Some(code) = key
        .strip_prefix("http-")
        .and_then(|s| s.parse::<StatusCode>().ok())
    {
        return (code, "provider unavailable").into_response();
    }
    if key == "chat-stream" {
        assert!(path.ends_with("/chat/completions") && body["stream"] == true);
        assert!(header("anthropic-version").is_none() && header("x-api-key").is_none());
        assert!(header("x-goog-api-key").is_none());
        return ([("content-type","text/event-stream")],
           concat!("data: {\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ready\"}}]}\n\n",
                   "data: {\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                   "data: [DONE]\n\n")).into_response();
    }
    if key == "key-down" {
        return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
    }
    let asked = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.key == key)
        .count();
    let wait = match key.as_str() {
        "key-busy" => Some("20"),
        "key-once" if asked == 1 => Some("1"),
        _ => None,
    };
    if let Some(wait) = wait {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", wait)],
            "too many requests",
        )
            .into_response();
    }
    let text = format!("answer from {key}");
    Json(if path.ends_with(":countTokens") {
        json!({"totalTokens":3})
    } else if path.ends_with(":generateContent") {
        json!({"modelVersion":"m","candidates":[{"content":{"role":"model","parts":[{"text":text}]},"finishReason":"STOP"}]})
    } else if path.ends_with("/chat/completions") {
        json!({"id":"c","object":"chat.completion","model":model,"choices":[{"index":0,
            "message":{"role":"assistant","content":text},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}})
    } else if path.ends_with("/messages") {
        json!({"id":"m","type":"message","role":"assistant","model":model,
            "content":[{"type":"text","text":text}],"stop_reason":"end_turn",
            "usage":{"input_tokens":3,"output_tokens":2}})
    } else {
        json!({"id":"r","object":"response","status":"completed","model":model,
            "output":[{"type":"message","id":"o","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":text,"annotations":[]}]}],
            "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}})
    })
    .into_response()
}

struct Exo {
    state: Arc<AppState>,
    calls: Calls,
    base: String,
    http: reqwest::Client,
}

impl Exo {
    async fn start() -> Exo {
        let calls = Calls::default();
        let upstream = serve(Router::new().fallback(provider).with_state(calls.clone())).await;
        let entry = |name: &str, protocol: &str| {
            json!({"name": name, "base_url": format!("{upstream}/{name}/v1"), "protocol": protocol,
                "keys": [format!("key-{name}")]})
        };
        let cfg: ProxyConfig = serde_json::from_value(json!({
            "default_provider": "main", "auto_failover": true, "strict_model_failover": false,
            "providers": {
                "main": entry("main", "responses"),
                "chat": entry("chat", "chat_completions"),
                "claude": entry("claude", "anthropic"),
                "down": entry("down", "responses"),
            }
        }))
        .unwrap();
        let state = AppState::new(cfg);
        let router = crate::app_router(state.clone());
        let base = serve(router).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Exo {
            state,
            calls,
            base,
            http,
        }
    }

    fn set(&self, app: &str, ids: &[&str]) {
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        set(app, &self.state.config_snapshot(), &ids, false).unwrap();
    }

    async fn ask(&self, path: &str, model: &str) -> (u16, String, Vec<Call>) {
        self.calls.lock().unwrap().clear();
        let messages = json!([{"role": "user", "content": "hi"}]);
        let body = match path {
            "responses" => json!({"model": model, "input": "hi"}),
            "generateContent" => json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            _ => json!({"model": model, "messages": messages, "max_tokens": 50}),
        };
        let url = if path == "generateContent" {
            format!("{}/p/main/v1beta/models/{model}:generateContent", self.base)
        } else {
            format!("{}/p/main/v1/{path}", self.base)
        };
        let mut request = self.http.post(url).json(&body);
        if path == "messages" {
            request = request.header("anthropic-version", "2023-06-01");
        } else if path == "generateContent" {
            request = request.header("x-goog-api-key", "local-client");
        }
        let answer = request.send().await.unwrap();
        let status = answer.status().as_u16();
        (
            status,
            answer.text().await.unwrap(),
            self.calls.lock().unwrap().clone(),
        )
    }
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

fn run(name: &str, body: fn()) {
    isolated(&format!("routing_tests::{name}"), body);
}

fn block_on(work: impl std::future::Future<Output = ()>) {
    fresh_profile();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(60), work)
            .await
            .unwrap();
    });
}

/// Chat Completions has another name for the thinking level, and not every provider
/// takes every level.
#[test]
fn the_thinking_level_reaches_chat_providers() {
    run("the_thinking_level_reaches_chat_providers", || {
        block_on(async {
            let exo = Exo::start().await;
            let ask = |model: &'static str, effort: Value, stream: bool| {
                let exo = &exo;
                async move {
                    exo.calls.lock().unwrap().clear();
                    let body = json!({ "model": model, "input": "hi", "stream": stream, "reasoning": { "effort": effort, "summary": "auto" } });
                    let answer = exo
                        .http
                        .post(format!("{}/p/chat/v1/responses", exo.base))
                        .json(&body)
                        .send()
                        .await
                        .unwrap();
                    let status = answer.status().as_u16();
                    let levels: Vec<_> = exo
                        .calls
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|c| c.effort.clone().unwrap_or_default())
                        .collect();
                    (status, levels.join(","))
                }
            };
            let is = |levels: &str| (200, levels.to_string());
            for stream in [false, true] {
                for level in ["low", "high", "xhigh"] {
                    assert_eq!(
                        ask("thinks", json!(level), stream).await,
                        is(level),
                        "{level} {stream}"
                    );
                }
                assert_eq!(
                    ask("thinks", Value::Null, stream).await,
                    is(""),
                    "nothing is made up"
                );
                let (status, levels) = ask("always-fails", json!("high"), stream).await;
                assert_eq!(
                    (status, levels.split(',').any(|l| l != "high")),
                    (400, false),
                    "another mistake changes nothing"
                );
            }
            // The first time Exo finds out. After that it knows, streaming or not.
            assert_eq!(
                ask("up-to-high", json!("xhigh"), true).await,
                is("xhigh,high")
            );
            assert_eq!(ask("up-to-high", json!("xhigh"), false).await, is("high"));
            assert_eq!(ask("up-to-high", json!("low"), true).await, is("low"));
            assert_eq!(ask("no-thinking", json!("max"), false).await, is("max,"));
            assert_eq!(ask("no-thinking", json!("max"), true).await, is("max,"));
            assert_eq!(ask("no-thinking", json!("low"), true).await, is("low,"));
        })
    });
}

#[test]
fn a_level_picked_in_exo_is_used_in_every_format() {
    run("a_level_picked_in_exo_is_used_in_every_format", || {
        block_on(async {
            let exo = Exo::start().await;
            let ids = [
                "exo/main@high/m",
                "exo/chat@high/m",
                "exo/claude@high/claude-opus-5-6",
                "exo/chat@max/up-to-high",
                "exo/chat/free",
            ];
            exo.set("opencode", &ids);
            for format in FORMATS {
                for id in &ids[..3] {
                    let (status, text, calls) = exo.ask(format, id).await;
                    assert_eq!(status, 200, "{format} {id}: {text}");
                    assert_eq!(
                        calls.last().unwrap().effort.as_deref(),
                        Some("high"),
                        "{format} {id}: {calls:?}"
                    );
                    assert!(!calls[0].model.contains('@'), "{calls:?}");
                }
                assert_eq!(
                    exo.ask(format, "exo-claude/main@high/m[1m]").await.2[0]
                        .effort
                        .as_deref(),
                    Some("high")
                );
                let (status, _, calls) = exo.ask(format, "exo/chat@max/up-to-high").await;
                assert_eq!(
                    (status, calls.last().unwrap().effort.as_deref()),
                    (200, Some("high")),
                    "{format}: {calls:?}"
                );
                assert_eq!(
                    exo.ask(format, "exo/chat/free").await.2[0].effort,
                    None,
                    "the app decides"
                );
                // An open chat still has the old level, or none.
                assert_eq!(exo.ask(format, "exo/main/m").await.0, 200);
                assert_eq!(exo.ask(format, "exo/main@low/other").await.0, 400);
            }
        })
    });
}

#[test]
fn the_page_gives_an_app_models_with_levels() {
    run("the_page_gives_an_app_models_with_levels", || {
        block_on(async {
            let exo = Exo::start().await;
            // Off, so that saving never touches a program on this PC.
            exo.state
                .update_config(|cfg| cfg.restart_codex_on_switch = false);
            let router = Router::new()
                .route("/:app/models", axum::routing::post(super::set_models))
                .with_state(exo.state.clone());
            let page = serve(router).await;
            let save = |app: &'static str, ids: &'static [&'static str]| {
                let ask = exo
                    .http
                    .post(format!("{page}/{app}/models"))
                    .json(&json!(ids));
                async move {
                    let answer = ask.send().await.unwrap();
                    (
                        answer.status().as_u16(),
                        answer.json::<serde_json::Value>().await.unwrap(),
                    )
                }
            };
            let good: &[&str] = &["exo/chat@high/m", "exo/main/m"];
            for app in ["opencode", "pi", "codex", "claude"] {
                let (status, said) = save(app, good).await;
                assert_eq!(status, 200, "{app}: {said}");
                assert_eq!(super::models::models(app), good, "{app}");
            }
            let (_, _, calls) = exo.ask("chat/completions", "exo/chat@high/m").await;
            assert_eq!(calls[0].effort.as_deref(), Some("high"));
            for (app, ids) in [
                ("opencode", &["exo/chat@huge/m"][..]),
                ("opencode", &["exo/gone/m"]),
                ("opencode", &[]),
                ("nothing", good),
            ] {
                let (status, said) = save(app, ids).await;
                assert_eq!((status, &said["ok"]), (400, &json!(false)), "{app} {ids:?}");
                assert!(
                    said["message"].as_str().is_some_and(|m| m.len() > 10),
                    "the page shows a reason: {said}"
                );
            }
            assert_eq!(
                super::models::models("opencode"),
                good,
                "a mistake changes nothing"
            );
            super::undo_last("opencode").unwrap();
            assert!(super::models::models("opencode").is_empty());
        })
    });
}

const FORMATS: [&str; 4] = [
    "responses",
    "chat/completions",
    "messages",
    "generateContent",
];

#[test]
fn each_model_goes_to_its_own_provider_in_every_format() {
    run(
        "each_model_goes_to_its_own_provider_in_every_format",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.set(
                    "opencode",
                    &["exo/main/same", "exo/chat/same", "exo/claude/org/claude-x"],
                );
                for format in FORMATS {
                    for (pid, model) in [
                        ("main", "same"),
                        ("chat", "same"),
                        ("claude", "org/claude-x"),
                    ] {
                        for id in [
                            format!("exo/{pid}/{model}"),
                            format!("exo-claude/{pid}/{model}[1m]"),
                        ] {
                            let (status, text, calls) = exo.ask(format, &id).await;
                            assert_eq!(status, 200, "{format} {id}: {text}");
                            assert!(
                                text.contains(&format!("answer from key-{pid}")),
                                "{format} {id}: {text}"
                            );
                            assert_eq!(calls.len(), 1, "{calls:?}");
                            assert_eq!(
                                (calls[0].key.as_str(), calls[0].model.as_str()),
                                (format!("key-{pid}").as_str(), model),
                                "{format} {id}"
                            );
                            assert!(calls[0].path.starts_with(&format!("/{pid}/")), "{calls:?}");
                        }
                    }
                    // A plain name still belongs to the app's own route.
                    let (_, _, calls) = exo.ask(format, "plain").await;
                    assert_eq!(
                        (calls[0].key.as_str(), calls[0].model.as_str()),
                        ("key-main", "plain")
                    );
                }
            })
        },
    );
}

#[test]
fn gemini_resource_names_keep_nested_slugs_aliases_and_price_suffixes() {
    run(
        "gemini_resource_names_keep_nested_slugs_aliases_and_price_suffixes",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    let mut google = cfg.providers["main"].clone();
                    google.base_url = google.base_url.replace("/main/v1", "/google/v1beta");
                    google.protocol = "gemini".into();
                    google.keys = vec!["key-google".into()];
                    cfg.providers.insert("google".into(), google);
                });
                exo.set(
                    "opencode",
                    &["exo/google/org/m:free", "exo/chat/org/m:free"],
                );
                let (status, body, calls) = exo.ask("generateContent", "exo/chat/org/m:free").await;
                assert_eq!((status, calls.len()), (200, 1), "{body}");
                assert_eq!(calls[0].model, "org/m:free");
                assert_eq!(calls[0].key, "key-chat");
                assert!(body.contains("answer from key-chat"));

                let project = exo
                    .http
                    .post(format!(
                        "{}/p/google/v1/projects/p/locations/us/publishers/google/models/m:generateContent",
                        exo.base
                    ))
                    .header("x-goog-api-key", "local-client")
                    .json(&json!({"contents":[{"parts":[{"text":"hi"}]}]}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(project.status().as_u16(), 200);
                assert!(project
                    .text()
                    .await
                    .unwrap()
                    .contains("answer from key-google"));
                let project_call = exo.calls.lock().unwrap().last().cloned().unwrap();
                assert_eq!(
                    project_call.path,
                    "/google/v1beta/projects/p/locations/us/publishers/google/models/m:generateContent"
                );
                assert_eq!(project_call.key, "key-google");

                for (provider, expected) in [("google", 200), ("chat", 501)] {
                    exo.calls.lock().unwrap().clear();
                    let reply = exo
                        .http
                        .post(format!(
                        "{}/p/main/v1beta/models/exo-claude/{provider}/org/m:free[1m]:countTokens",
                        exo.base
                    ))
                        .json(&json!({"contents":[{"parts":[{"text":"hi"}]}]}))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(reply.status().as_u16(), expected);
                    let text = reply.text().await.unwrap();
                    let calls = exo.calls.lock().unwrap();
                    if expected == 200 {
                        assert_eq!(calls.len(), 1);
                        assert_eq!(calls[0].key, "key-google");
                        assert_eq!(
                            calls[0].path,
                            "/google/v1beta/models/org%2Fm%3Afree:countTokens"
                        );
                        assert!(text.contains("totalTokens"));
                    } else {
                        assert!(calls.is_empty());
                    }
                }
            })
        },
    );
}

#[test]
fn a_removed_model_or_a_broken_provider_never_reaches_another_one() {
    run(
        "a_removed_model_or_a_broken_provider_never_reaches_another_one",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.set("pi", &["exo/chat/a", "exo/chat/b", "exo/down/a"]);
                exo.set("pi", &["exo/chat/a", "exo/down/a"]);
                for format in FORMATS {
                    let (status, text, calls) = exo.ask(format, "exo/chat/b").await;
                    assert_eq!(status, 400, "{format}: {text}");
                    assert!(text.contains("no longer offers"), "{format}: {text}");
                    assert!(calls.is_empty(), "{format}: {calls:?}");

                    let (status, _, calls) = exo.ask(format, "exo/down/a").await;
                    assert!(status >= 400, "{format}");
                    assert!(
                        calls.iter().all(|c| c.key == "key-down"),
                        "{format}: {calls:?}"
                    );
                }
                exo.state.update_config(|cfg| cfg.providers.remove("chat"));
                let (status, _, calls) = exo.ask("messages", "exo/chat/a").await;
                assert_eq!((status, calls.len()), (400, 0));
            })
        },
    );
}

/// b3 code has no list of its own: it asks for one, then sends back the names it got.
#[test]
fn b3_code_gets_its_models_from_exo_and_reaches_every_provider() {
    run(
        "b3_code_gets_its_models_from_exo_and_reaches_every_provider",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.set("pi", &["exo/chat/only-in-pi"]);
                exo.set(
                    "b3code",
                    &[
                        "exo/main@high/m",
                        "exo/chat/m",
                        "exo/claude/claude-opus-5-6",
                    ],
                );
                let settings = fs::read_to_string(&crate::b3code::settings_paths()[0]).unwrap();
                let settings: Value = serde_json::from_str(&settings).unwrap();
                let address = settings["providerInstances"]["exo"]["config"]["baseUrl"]
                    .as_str()
                    .unwrap();
                let base = format!("{}/p/{}", exo.base, address.split_once("/p/").unwrap().1);

                let listed: Value = exo
                    .http
                    .get(format!("{base}/models"))
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let shown: Vec<_> = listed["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| {
                        (
                            m["id"].as_str().unwrap(),
                            m["name"].as_str().unwrap(),
                            m["owned_by"].as_str().unwrap(),
                        )
                    })
                    .collect();
                assert_eq!(
                    shown,
                    [
                        ("exo/main@high/m", "m (main, high)", "main"),
                        ("exo/chat/m", "m (chat)", "chat"),
                        (
                            "exo/claude/claude-opus-5-6",
                            "claude-opus-5-6 (claude)",
                            "claude"
                        )
                    ]
                );

                for ((id, ..), (key, effort)) in shown.iter().zip([
                    ("key-main", "high"),
                    ("key-chat", "low"),
                    ("key-claude", "low"),
                ]) {
                    exo.calls.lock().unwrap().clear();
                    let body =
                        json!({ "model": id, "input": "hi", "reasoning": { "effort": "low" } });
                    let answer = exo
                        .http
                        .post(format!("{base}/responses"))
                        .json(&body)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(answer.status().as_u16(), 200, "{id}");
                    let calls = exo.calls.lock().unwrap().clone();
                    assert_eq!(
                        (calls[0].key.as_str(), calls[0].effort.as_deref()),
                        (key, Some(effort)),
                        "{id}: {calls:?}"
                    );
                }
                let activity = exo.state.activity.lock().unwrap();
                assert!(
                    activity.len() == 3 && activity.iter().all(|r| r.client == "b3code"),
                    "Exo knows who asked"
                );
            })
        },
    );
}

#[test]
fn claude_code_and_desktop_reach_every_provider() {
    run("claude_code_and_desktop_reach_every_provider", || {
        block_on(async {
            let exo = Exo::start().await;
            exo.set("claude", &["exo/chat/gpt-x", "exo/claude/claude-y"]);
            let settings = fs::read_to_string(claude_settings_path()).unwrap();
            let settings: Value = serde_json::from_str(&settings).unwrap();
            assert_eq!(
                settings["env"]["CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY"],
                "1"
            );
            assert_eq!(settings["model"], "exo-claude/chat/gpt-x");

            let url = settings["env"]["ANTHROPIC_BASE_URL"].as_str().unwrap();
            let path = url.split_once("/p/").unwrap().1;
            let ask = format!("{}/p/{path}/v1/models?limit=1000", exo.base);
            let listed: Value = exo
                .http
                .get(ask)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let shown: Vec<_> = listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap())
                .collect();
            assert_eq!(
                shown,
                ["exo-claude/chat/gpt-x", "exo-claude/claude/claude-y"]
            );
            assert_eq!(listed["data"][0]["display_name"], "gpt-x (chat)");

            let desktop = || -> Vec<(String, String)> {
                let text = fs::read_to_string(config::claude_desktop_profile_path()).unwrap();
                let profile: Value = serde_json::from_str(&text).unwrap();
                profile["inferenceModels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| {
                        (
                            m["name"].as_str().unwrap().into(),
                            m["labelOverride"].as_str().unwrap().into(),
                        )
                    })
                    .collect()
            };
            let before = desktop();
            assert_eq!(before[0].1, "gpt-x (chat)");
            for ((name, _), key) in before.iter().zip(["key-chat", "key-claude"]) {
                let (status, text, calls) = exo.ask("messages", name).await;
                assert_eq!(status, 200, "{text}");
                assert_eq!(calls[0].key, key);
            }

            // An open chat keeps the old name: it must fail, not change provider.
            exo.set("claude", &["exo/claude/claude-y", "exo/main/z"]);
            assert_eq!(desktop()[0].0, before[1].0, "a model keeps its name");
            let (status, text, calls) = exo.ask("messages", &before[0].0).await;
            assert_eq!((status, calls.len()), (400, 0), "{text}");

            super::api::undo_last("claude").unwrap();
            let (status, _, calls) = exo.ask("messages", &before[0].0).await;
            assert_eq!((status, calls[0].key.as_str()), (200, "key-chat"));
        })
    });
}

#[test]
fn every_preset_is_asked_at_its_own_address_and_format() {
    run(
        "every_preset_is_asked_at_its_own_address_and_format",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let upstream = exo.state.config_snapshot().providers["main"]
                    .base_url
                    .replace("/main/v1", "");
                let presets = crate::presets::tests::all();
                let path = |url: &str| url.splitn(4, '/').nth(3).unwrap().to_string();
                exo.state.update_config(|cfg| {
                    for p in &presets {
                        let entry = json!({
                            "name": p.name,
                            "base_url": format!("{upstream}/{}", path(&p.base_url)),
                            "protocol": p.protocol,
                            "keys": [format!("key-{}", p.id)]
                        });
                        cfg.providers
                            .insert(p.id.clone(), serde_json::from_value(entry).unwrap());
                    }
                });
                let ids: Vec<String> = presets.iter().map(|p| format!("exo/{}/m", p.id)).collect();
                exo.set(
                    "opencode",
                    &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                );
                for (p, id) in presets.iter().zip(&ids) {
                    let leaf = match p.protocol.as_str() {
                        "responses" => "responses",
                        "anthropic" => "messages",
                        "gemini" => "models/m:generateContent",
                        _ => "chat/completions",
                    };
                    for format in FORMATS {
                        let (status, text, calls) = exo.ask(format, id).await;
                        assert_eq!((status, calls.len()), (200, 1), "{format} {id}: {text}");
                        assert_eq!(
                            calls[0].path,
                            format!("/{}/{leaf}", path(&p.base_url)),
                            "{format} {id}"
                        );
                        assert_eq!(calls[0].key, format!("key-{}", p.id));
                        let reply: Value = serde_json::from_str(&text).unwrap();
                        let answer = match format {
                            "responses" => &reply["output"][0]["content"][0]["text"],
                            "messages" => &reply["content"][0]["text"],
                            "generateContent" => {
                                &reply["candidates"][0]["content"]["parts"][0]["text"]
                            }
                            _ => &reply["choices"][0]["message"]["content"],
                        };
                        assert_eq!(
                            answer,
                            &format!("answer from key-{}", p.id),
                            "{format} {id}: {text}"
                        );
                    }
                }
            })
        },
    );
}

#[test]
fn a_new_provider_never_replaces_one_with_the_same_name() {
    run(
        "a_new_provider_never_replaces_one_with_the_same_name",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let url = exo.state.config_snapshot().providers["main"]
                    .base_url
                    .clone();
                let save = |body: Value| {
                    let request = serde_json::from_value(body).unwrap();
                    crate::api_save_provider(State(exo.state.clone()), Json(request))
                };
                let new = json!({"name": "Deep Seek", "base_url": url, "keys": "first"});
                assert_eq!(save(new.clone()).await.status(), 200);
                let again = json!({"name": "DeepSeek", "base_url": url, "keys": "second"});
                assert_eq!(save(again).await.status(), 409);
                assert_eq!(
                    exo.state.config_snapshot().providers["deepseek"].keys,
                    ["first"]
                );
                // Editing it still works.
                let edit =
                    json!({"id": "deepseek", "name": "DeepSeek", "base_url": url, "keys": "third"});
                assert_eq!(save(edit).await.status(), 200);
                assert_eq!(
                    exo.state.config_snapshot().providers["deepseek"].keys,
                    ["third"]
                );
            })
        },
    );
}

#[test]
fn a_rate_limited_provider_hands_over_instead_of_waiting() {
    run(
        "a_rate_limited_provider_hands_over_instead_of_waiting",
        || {
            block_on(async {
                for (keys, backups, answered_by) in [
                    // A long wait with a backup ready.
                    (vec!["key-busy"], vec!["chat"], "key-chat"),
                    // Another key of the same provider comes first.
                    (vec!["key-busy", "key-main"], vec!["chat"], "key-main"),
                    (vec!["key-busy", "key-busy"], vec!["chat"], "key-chat"),
                    // A short wait isn't worth changing provider for.
                    (vec!["key-once"], vec!["chat"], "key-once"),
                    (vec!["key-once"], vec![], "key-once"),
                ] {
                    let exo = Exo::start().await;
                    exo.state.update_config(|cfg| {
                        let main = cfg.providers.get_mut("main").unwrap();
                        main.keys = keys.iter().map(|k| k.to_string()).collect();
                        // Stealth mode never changes keys.
                        main.stealth_mode = false;
                        cfg.auto_failover = !backups.is_empty();
                        cfg.failover_queue = backups.iter().map(|b| b.to_string()).collect();
                    });
                    let answer = tokio::time::timeout(
                        std::time::Duration::from_secs(8),
                        exo.ask("responses", "same"),
                    )
                    .await;
                    let (status, text, calls) =
                        answer.unwrap_or_else(|_| panic!("{keys:?} {backups:?} kept waiting"));
                    assert_eq!(status, 200, "{text}");
                    assert_eq!(
                        calls.last().unwrap().key,
                        answered_by,
                        "{keys:?} {backups:?}"
                    );
                }
            })
        },
    );
}

#[test]
fn stale_paths_and_compaction_never_reach_a_default() {
    run("stale_paths_and_compaction_never_reach_a_default", || {
        block_on(async {
            let exo = Exo::start().await;
            for failover in [true, false] {
                exo.state.update_config(|cfg| cfg.auto_failover = failover);
                for (route, model, status) in [
                    ("p/gone/v1/responses", "plain", 404),
                    ("p/MAIN/v1/chat/completions", "plain", 404),
                    ("p/gone/v1beta/models/m:generateContent", "plain", 404),
                    ("p/gone/b3code/v1/responses", "plain", 404),
                    ("p/main/v1/responses/compact", "exo/gone/secret", 400),
                    ("v1/responses/compact", "exo/chat/unlisted", 400),
                ] {
                    let response = exo
                        .http
                        .post(format!("{}/{route}", exo.base))
                        .json(&json!({"model":model,"input":"fixture only"}))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status().as_u16(), status, "{route}: {model}");
                }
            }
            let rejected = exo
                .http
                .post(format!("{}/v1/responses", exo.base))
                .header("content-encoding", "gzip")
                .body("not compressed")
                .send()
                .await
                .unwrap();
            assert_eq!(rejected.status(), 415);
            assert!(exo.calls.lock().unwrap().is_empty());
        })
    });
}

#[test]
fn management_requires_a_local_session_including_streams_and_exports() {
    run(
        "management_requires_a_local_session_including_streams_and_exports",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let session = crate::guard::session();
                let url = |path: &str| format!("{}{}", exo.base, path);
                let get = |path: &str| exo.http.get(url(path));
                let paired = |path: &str| get(path).header("x-exo-session", session);
                assert_eq!(get("/_api/health").send().await.unwrap().status(), 200);
                let page = get("/_ui").send().await.unwrap();
                assert!(page.headers()["content-security-policy"]
                    .to_str()
                    .unwrap()
                    .contains("frame-ancestors 'none'"));
                assert!(!page.text().await.unwrap().contains(session));
                for path in [
                    "/_api/state",
                    "/_api/events",
                    "/_api/dubias",
                    "/_api/provider/main",
                    "/_api/export?include_keys=1",
                ] {
                    let denied = get(path).header("x-exo-editor", "1").send().await.unwrap();
                    assert_eq!(denied.status(), 401, "{path}");
                    assert_eq!(denied.headers()["cache-control"], "no-store");
                }
                assert_eq!(
                    paired("/_api/export?include_keys=1")
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    403
                );
                let export = paired("/_api/export?include_keys=1")
                    .header("x-exo-export", "confirmed")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(export.headers()["cache-control"], "no-store");
                assert!(export.text().await.unwrap().contains("key-main"));
                for path in [
                    "/_api/app-plugins/list",
                    "/_api/app-plugins/change",
                    "/_api/chats/open",
                    "/_api/skill-finder/change",
                    "/_api/settings",
                    "/_api/balance/main",
                ] {
                    let denied = exo
                        .http
                        .post(url(path))
                        .header("origin", &exo.base)
                        .header("x-exo-editor", "1")
                        .json(&json!({}))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(denied.status(), 401, "{path}");
                    let foreign = exo
                        .http
                        .post(url(path))
                        .header("origin", "https://foreign.invalid")
                        .header("x-exo-editor", "1")
                        .header("x-exo-session", session)
                        .json(&json!({}))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(foreign.status(), 403, "{path}");
                }
                let toggle = || {
                    exo.http
                        .post(url("/_api/toggle"))
                        .json(&json!({"enabled":false}))
                };
                assert_eq!(
                    toggle()
                        .header("origin", &exo.base)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    401
                );
                assert_eq!(
                    toggle()
                        .header("origin", "http://localhost:123")
                        .header("x-exo-session", session)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    403
                );
                assert!(exo.state.enabled.load(std::sync::atomic::Ordering::Relaxed));
                let ok = toggle()
                    .header("origin", &exo.base)
                    .header("x-exo-session", session)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(ok.status(), 200);
                assert!(!exo.state.enabled.load(std::sync::atomic::Ordering::Relaxed));
            })
        },
    );
}

#[test]
fn legacy_credentials_in_addresses_do_not_appear_in_routine_management_responses() {
    run(
        "legacy_credentials_in_addresses_do_not_appear_in_routine_management_responses",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    let entry = cfg.providers.get_mut("main").unwrap();
                    entry.name.clear();
                    entry.base_url = "https://legacy-user:legacy-secret@invalid.example/v1".into();
                    entry.mirror_urls = vec![
                        "https://invalid.example/v1?key=legacy-mirror".into(),
                        "https://mirror.example/v1".into(),
                    ];
                    entry
                        .extra_headers
                        .insert("x-private".into(), "legacy-header".into());
                });
                for path in [
                    "/_api/state",
                    "/_api/provider/main",
                    "/_api/export",
                    "/_api/cc-switch/export",
                ] {
                    let reply = exo
                        .http
                        .get(format!("{}{path}", exo.base))
                        .header("x-exo-session", crate::guard::session())
                        .header("x-exo-export", "confirmed")
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(reply.status(), 200);
                    let body = reply.text().await.unwrap().to_lowercase();
                    assert!(body.contains("https://mirror.example/v1"), "{path}");
                    assert!(
                        !body.contains("legacy-") && !body.contains("key-main"),
                        "{path}"
                    );
                }
                assert!(exo.state.config_snapshot().providers["main"]
                    .base_url
                    .contains("legacy-"));
                assert_eq!(exo.ask("responses", "m").await.0, 503);
                assert!(exo.calls.lock().unwrap().is_empty());
            })
        },
    )
}

#[test]
fn editing_metadata_preserves_secrets_only_at_the_same_destination() {
    run(
        "editing_metadata_preserves_secrets_only_at_the_same_destination",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let url = exo.state.config_snapshot().providers["main"]
                    .base_url
                    .clone();
                exo.state.update_config(|cfg| {
                    let entry = cfg.providers.get_mut("main").unwrap();
                    entry.env_key = "FIXTURE_ONLY_API_KEY".into();
                    entry
                        .extra_headers
                        .insert("x-private".into(), "fixture-only-header".into());
                });
                for path in ["/_api/provider/main", "/_api/state"] {
                    let res = exo
                        .http
                        .get(format!("{}{path}", exo.base))
                        .header("x-exo-session", crate::guard::session())
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(res.status(), 200);
                    let text = res.text().await.unwrap();
                    assert!(
                        !text.contains("key-main")
                            && !text.contains("fixture-only-header")
                            && !text.contains("x-private")
                    );
                    assert!(text.contains("header_count"));
                }
                let edit = |url: &str| {
                    exo.http
                        .post(format!("{}/_api/provider", exo.base))
                        .header("x-exo-session", crate::guard::session())
                        .json(&json!({"id":"main","name":"Updated","base_url":url}))
                        .send()
                };
                assert_eq!(edit(&url).await.unwrap().status(), 200);
                let cfg = exo.state.config_snapshot();
                assert_eq!(cfg.providers["main"].keys, ["key-main"]);
                assert_eq!(
                    cfg.providers["main"].extra_headers["x-private"],
                    "fixture-only-header"
                );
                assert!(crate::config::get_user_env_var("FIXTURE_ONLY_API_KEY").is_empty());
                assert_eq!(
                    edit(&format!("{url}/different")).await.unwrap().status(),
                    200
                );
                let cfg = exo.state.config_snapshot();
                assert!(
                    cfg.providers["main"].keys.is_empty()
                        && cfg.providers["main"].extra_headers.is_empty()
                );
            })
        },
    );
}

#[test]
fn latency_probes_are_anonymous_and_promotion_is_destination_specific() {
    run(
        "latency_probes_are_anonymous_and_promotion_is_destination_specific",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let url = serve(Router::new().fallback(|headers: HeaderMap| async move {
                    if ["authorization", "x-api-key", "x-private", "x-exo-session"]
                        .iter()
                        .any(|k| headers.contains_key(*k))
                    {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                }))
                .await;
                let a = format!("{url}/primary/v1");
                let b = format!("{url}/mirror/v1");
                exo.state.update_config(|cfg| {
                    let entry = cfg.providers.get_mut("main").unwrap();
                    entry.base_url = a.clone();
                    entry.mirror_urls = vec![b.clone()];
                    entry
                        .extra_headers
                        .insert("x-private".into(), "fixture-only-header".into());
                });
                let test = |body: Value| {
                    exo.http
                        .post(format!("{}/_api/speedtest/main", exo.base))
                        .header("x-exo-session", crate::guard::session())
                        .json(&body)
                        .send()
                };
                assert_eq!(test(json!({"promote":true})).await.unwrap().status(), 400);
                assert_eq!(exo.state.config_snapshot().providers["main"].base_url, a);
                let result = test(json!({"promote":true,"approved_url":b}))
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(result["promoted"], b);
                assert!(result["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["status"] == 401));
                assert_eq!(exo.state.config_snapshot().providers["main"].base_url, b);
            })
        },
    );
}

#[test]
fn session_import_only_wires_matching_subscription_apps() {
    run(
        "session_import_only_wires_matching_subscription_apps",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let answer = exo
                    .http
                    .post(format!("{}/_api/import/oauth", exo.base))
                    .header("x-exo-session", crate::guard::session())
                    .header("origin", &exo.base)
                    .header("x-exo-editor", "1")
                    .json(&json!({"model":"m","files":[
                        {"claudeAiOauth":{"accessToken":"synthetic-claude-import"}},
                        {"tokens":{"access_token":"synthetic-codex-import"}},
                        {"OPENAI_API_KEY":"synthetic-session-key"}
                    ]}))
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(answer["imported"], 3, "{answer}");
                let snapshot = exo.state.config_snapshot();
                for (app, pid, allowed) in [
                    ("codex", "codex-session", true),
                    ("claude", "anthropic-session", true),
                    ("opencode", "openai-session", true),
                    ("claude", "codex-session", false),
                    ("codex", "anthropic-session", false),
                    ("pi", "anthropic-session", false),
                ] {
                    let entry = &snapshot.providers[pid];
                    assert_eq!(
                        crate::wiring::check_wiring(&snapshot, pid, entry, app, true).is_ok(),
                        allowed
                    );
                    assert!(
                        crate::wiring::check_wiring(&snapshot, pid, entry, app, false).is_err()
                    );
                    let ids = [format!("exo/{pid}/m")];
                    let wired = set(app, &snapshot, &ids, false);
                    assert_eq!(wired.is_ok(), allowed, "{app} {pid} {wired:?}");
                    if allowed {
                        assert_eq!(super::models::models(app), ids);
                    }
                }
                let mixed = ["exo/main/m".into(), "exo/anthropic-session/m".into()];
                assert!(set("codex", &snapshot, &mixed, false).is_err());
                assert_eq!(super::models::models("codex"), ["exo/codex-session/m"]);
                let state = exo
                    .http
                    .get(format!("{}/_api/state", exo.base))
                    .header("x-exo-session", crate::guard::session())
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert!(!state.to_string().contains("synthetic-"));
                for service in ["anthropic", "codex", "openai"] {
                    assert!(state["providers"].as_array().unwrap().iter().any(|p| p
                        ["session_only"]
                        == true
                        && p["session_service"] == service
                        && p["usable"] == true));
                }
            })
        },
    );
}

#[test]
fn anonymous_loopback_inference_and_catalog_send_no_client_or_placeholder_key() {
    run(
        "anonymous_loopback_inference_and_catalog_send_no_client_or_placeholder_key",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let upstream = serve(Router::new().fallback(
                    |headers: HeaderMap, OriginalUri(uri): OriginalUri| async move {
                        for name in [
                            "authorization",
                            "x-api-key",
                            "x-goog-api-key",
                            "x-exo-session",
                            "cookie",
                        ] {
                            assert!(!headers.contains_key(name), "{name}");
                        }
                        assert!(!uri.query().unwrap_or_default().contains("client-token"));
                        if uri.path().ends_with("/models") {
                            Json(json!({"data":[{"id":"local-model"}]}))
                        } else {
                            Json(json!({"model":"local-model","status":"completed","output":[]}))
                        }
                    },
                ))
                .await;
                exo.state.update_config(|cfg| {
                    let entry = cfg.providers.get_mut("main").unwrap();
                    entry.keys.clear();
                    entry.base_url = format!("{upstream}/v1");
                });
                exo.set("opencode", &["exo/main/local-model"]);
                crate::probe::scan_provider_catalog(exo.state.clone(), "main".into()).await;
                assert_eq!(
                    exo.state.probe_states.lock().unwrap()["main"].models,
                    ["local-model"]
                );
                for (proto, path, body) in [
                    (
                        "responses",
                        "v1/responses",
                        json!({"model":"local-model","input":"hello"}),
                    ),
                    (
                        "anthropic",
                        "v1/messages",
                        json!({"model":"local-model","messages":[]}),
                    ),
                    (
                        "chat_completions",
                        "v1/chat/completions",
                        json!({"model":"local-model","messages":[]}),
                    ),
                    (
                        "gemini",
                        "v1beta/models/local-model:generateContent",
                        json!({"contents":[]}),
                    ),
                ] {
                    exo.state.update_config(|cfg| {
                        cfg.providers.get_mut("main").unwrap().protocol = proto.into()
                    });
                    let answer = exo
                        .http
                        .post(format!("{}/p/main/{path}?key=client-token", exo.base))
                        .header("authorization", "Bearer client-token")
                        .header("x-api-key", "client-token")
                        .header("x-goog-api-key", "client-token")
                        .header("x-exo-session", "client-token")
                        .json(&body)
                        .send()
                        .await
                        .unwrap();
                    let status = answer.status();
                    assert_eq!(status, 200, "{proto}: {}", answer.text().await.unwrap());
                }
            })
        },
    );
}

#[test]
fn catalog_consent_never_sends_prompts_or_accepts_results_for_a_replaced_provider() {
    run(
        "catalog_consent_never_sends_prompts_or_accepts_results_for_a_replaced_provider",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let calls = Arc::new(Mutex::new(Vec::new()));
                let seen = calls.clone();
                let missing = serve(Router::new().fallback(move |method: axum::http::Method| {
                    seen.lock().unwrap().push(method);
                    async { StatusCode::NOT_FOUND }
                }))
                .await;
                exo.state.update_config(|cfg| {
                    let entry = cfg.providers.get_mut("main").unwrap();
                    entry.stealth_mode = false;
                    entry.base_url = format!("{missing}/v1");
                });
                crate::probe::scan_provider_catalog(exo.state.clone(), "main".into()).await;
                assert_eq!(calls.lock().unwrap().as_slice(), [axum::http::Method::GET]);

                let started = Arc::new(tokio::sync::Notify::new());
                let release = Arc::new(tokio::sync::Notify::new());
                let (arrive, wait) = (started.clone(), release.clone());
                let old = serve(Router::new().fallback(move || {
                    let (arrive, wait) = (arrive.clone(), wait.clone());
                    async move {
                        arrive.notify_one();
                        wait.notified().await;
                        Json(json!({"data":[{"id":"stale"}]}))
                    }
                }))
                .await;
                exo.state.update_config(|cfg| {
                    cfg.providers.get_mut("main").unwrap().base_url = format!("{old}/v1")
                });
                let before = exo.state.config_snapshot();
                let task = tokio::spawn(crate::probe::scan_provider_catalog(
                    exo.state.clone(),
                    "main".into(),
                ));
                tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
                    .await
                    .unwrap();
                exo.state.update_config(|cfg| {
                    cfg.providers.get_mut("main").unwrap().name = "renamed".into()
                });
                assert!(exo.state.current_probes("main", &before).is_some());
                exo.state.update_config(|cfg| {
                    cfg.providers.get_mut("main").unwrap().keys = vec!["new-account".into()]
                });
                release.notify_one();
                task.await.unwrap();
                assert!(exo.state.current_probes("main", &before).is_none());
                assert!(!exo.state.probe_states.lock().unwrap().contains_key("main"));
            })
        },
    );
}

#[test]
fn google_openai_compatibility_is_not_native_gemini() {
    run("google_openai_compatibility_is_not_native_gemini", || {
        block_on(async {
            let exo = Exo::start().await;
            exo.state.update_config(|cfg| {
                let entry = cfg.providers.get_mut("main").unwrap();
                entry.protocol = "auto".into();
                entry.base_url = entry.base_url.replace("/main/v1", "/v1beta/openai");
            });
            for format in ["responses", "chat/completions"] {
                let (status, text, calls) = exo.ask(format, "m").await;
                assert_eq!((status, calls.len()), (200, 1), "{text}");
                assert_eq!(calls[0].path, "/v1beta/openai/chat/completions");
                assert!(text.contains("answer from key-main"));
            }
            exo.calls.lock().unwrap().clear();
            let snapshot = exo.state.config_snapshot();
            let entry = &snapshot.providers["main"];
            let probe =
                crate::probe::test_single_model_raw(&exo.http, entry, "key-main", "m").await;
            assert_eq!(probe.state, "ok", "{}", probe.detail);
            let identity = crate::features::verify_model_identity(&exo.http, entry, "m").await;
            assert_eq!(identity.verdict, "verified", "{}", identity.detail);
            let calls = exo.calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert!(calls
                .iter()
                .all(|c| c.path == "/v1beta/openai/chat/completions"));
        })
    });
}

#[test]
fn identity_checks_respect_each_wire_and_do_not_invent_a_matching_model() {
    run(
        "identity_checks_respect_each_wire_and_do_not_invent_a_matching_model",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let mut entry = exo.state.config_snapshot().providers["main"].clone();
                for (protocol, path) in [
                    ("gemini", "models/m:generateContent"),
                    ("responses", "responses"),
                    ("chat_completions", "chat/completions"),
                    ("anthropic", "messages"),
                ] {
                    entry.protocol = protocol.into();
                    let got = crate::features::verify_model_identity(&exo.http, &entry, "m").await;
                    assert_eq!(got.verdict, "verified", "{protocol}: {}", got.detail);
                    let call = exo.calls.lock().unwrap().pop().unwrap();
                    assert_eq!(call.path, format!("/main/v1/{path}"));
                    assert_eq!(call.key, "key-main");
                    let probe =
                        crate::probe::test_single_model_raw(&exo.http, &entry, "key-main", "m")
                            .await;
                    assert_eq!(probe.state, "ok", "{protocol}: {}", probe.detail);
                    let call = exo.calls.lock().unwrap().pop().unwrap();
                    assert_eq!(call.path, format!("/main/v1/{path}"));
                    assert_eq!(call.key, "key-main");
                }
                let empty = serve(Router::new().fallback(|| async { Json(json!({})) })).await;
                entry.base_url = format!("{empty}/v1");
                let got = crate::features::verify_model_identity(&exo.http, &entry, "m").await;
                assert_eq!(got.verdict, "unverified");
                let not_live =
                    crate::probe::test_single_model_raw(&exo.http, &entry, "key-main", "m").await;
                assert_eq!(not_live.state, "fail");
                let denied = serve(Router::new().fallback(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error":{"message":"Bad key-main"}})),
                    )
                }))
                .await;
                entry.base_url = format!("{denied}/v1");
                let denied =
                    crate::probe::test_single_model_raw(&exo.http, &entry, "key-main", "m").await;
                assert_eq!(denied.code, 401);
                assert!(!denied.detail.contains("key-main"));
            })
        },
    );
}

#[test]
fn a_forced_event_stream_keeps_its_seat_and_uses_the_selected_translator() {
    run(
        "a_forced_event_stream_keeps_its_seat_and_uses_the_selected_translator",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let release = Arc::new(tokio::sync::Notify::new());
                let wait = release.clone();
                let upstream = serve(Router::new().fallback(move || {
                let wait = wait.clone();
                async move {
                    let (tx, rx) = tokio::sync::mpsc::channel::<Result<&'static str, std::io::Error>>(4);
                    tokio::spawn(async move {
                        tx.send(Ok("data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")).await.unwrap();
                        wait.notified().await;
                        tx.send(Ok("data: [DONE]\n\n")).await.unwrap();
                    });
                    ([("content-type","text/event-stream")],
                        axum::body::Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)))
                }
            })).await;
                exo.state.update_config(|cfg| {
                    cfg.providers.get_mut("chat").unwrap().base_url = format!("{upstream}/v1")
                });
                let answer = exo
                    .http
                    .post(format!("{}/p/chat/v1/responses", exo.base))
                    .json(&json!({"model":"m","input":"hello","stream":false}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status(), 200);
                assert_eq!(answer.headers()["content-type"], "text/event-stream");
                let slot = exo.state.slots.lock().unwrap()["chat"][0].clone();
                assert_eq!(slot.active_streams(), 1);
                release.notify_one();
                let body = answer.text().await.unwrap();
                assert!(
                    body.contains("response.output_text.delta")
                        && body.contains("response.completed"),
                    "{body}"
                );
                assert_eq!(slot.active_streams(), 0);
            })
        },
    );
}

#[test]
fn automatic_protocol_negotiation_is_scoped_bounded_and_optional() {
    run(
        "automatic_protocol_negotiation_is_scoped_bounded_and_optional",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    cfg.auto_failover = false;
                    let main = cfg.providers.get_mut("main").unwrap();
                    main.protocol = "auto".into();
                    main.keys = vec!["key-responses-only".into()];
                });
                let (status, _, calls) = exo.ask("messages", "m").await;
                assert_eq!((status, calls.len()), (404, 1));
                exo.state.update_config(|cfg| {
                    cfg.providers
                        .get_mut("main")
                        .unwrap()
                        .stealth_protocol_retry = true
                });
                for (model, len) in [("m", 2), ("m", 1), ("m2", 2)] {
                    let (status, body, calls) = exo.ask("messages", model).await;
                    assert_eq!((status, calls.len()), (200, len), "{body} {calls:?}");
                    assert_eq!(calls.last().unwrap().path, "/main/v1/responses");
                    assert_eq!(
                        serde_json::from_str::<Value>(&body).unwrap()["type"],
                        "message"
                    );
                }
                exo.state.update_config(|cfg| {
                    cfg.providers
                        .get_mut("main")
                        .unwrap()
                        .stealth_protocol_retry = false
                });
                assert_eq!(exo.ask("messages", "m").await.0, 404);
                exo.state.update_config(|cfg| {
                    let main = cfg.providers.get_mut("main").unwrap();
                    main.stealth_mode = false;
                    main.keys = vec!["http-404".into()];
                });
                let (status, _, calls) = exo.ask("messages", "m").await;
                assert_eq!(status, 404);
                assert_eq!(calls.len(), 3);
                assert_eq!(
                    calls
                        .iter()
                        .map(|call| &call.path)
                        .collect::<std::collections::HashSet<_>>()
                        .len(),
                    3
                );
            })
        },
    );
}

#[test]
fn failover_changes_protocol_without_changing_client_or_leaking_auth() {
    run(
        "failover_changes_protocol_without_changing_client_or_leaking_auth",
        || {
            block_on(async {
                for code in [401, 403, 408, 425, 429, 503] {
                    let exo = Exo::start().await;
                    exo.state.update_config(|cfg| {
                        cfg.failover_queue = vec!["chat".into()];
                        let main = cfg.providers.get_mut("main").unwrap();
                        main.protocol = "anthropic".into();
                        main.keys = vec![format!("http-{code}")];
                        cfg.providers.get_mut("chat").unwrap().keys = vec!["chat-stream".into()];
                        cfg.external_cache_enabled = true;
                    });
                    let answer = exo.http.post(format!("{}/p/main/v1/messages",exo.base))
                    .header("x-api-key","local-client")
                    .header("anthropic-version","2023-06-01")
                    .header("x-exo-inbound-client","responses")
                    .header("x-exo-failover-from","forged")
                    .header("x-exo-probe-native","1")
                    .json(&json!({"model":"m","messages":[{"role":"user","content":"hello"}],"max_tokens":200,"stream":true})).send().await.unwrap();
                    let status = answer.status();
                    let text = answer.text().await.unwrap();
                    assert_eq!(status, 200, "{code}: {text}");
                    assert!(
                        text.contains("message_start")
                            && text.contains("ready")
                            && text.contains("message_stop"),
                        "{code}: {text}"
                    );
                    let calls = exo.calls.lock().unwrap();
                    assert_eq!(calls.first().unwrap().path, "/main/v1/messages");
                    assert_eq!(calls.last().unwrap().path, "/chat/v1/chat/completions");
                    let record = exo.state.activity.lock().unwrap().front().unwrap().clone();
                    assert!(record.failover_used && record.translated && record.pid == "chat");
                    assert_eq!(
                        exo.state
                            .external_cache_writes
                            .load(std::sync::atomic::Ordering::Relaxed),
                        0
                    );
                }
            })
        },
    );
}

#[test]
fn a_slow_failure_does_not_commit_successful_sse_headers() {
    run(
        "a_slow_failure_does_not_commit_successful_sse_headers",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    cfg.auto_failover = false;
                    cfg.providers.get_mut("main").unwrap().keys = vec!["key-late".into()];
                });
                let answer = exo
                    .http
                    .post(format!("{}/p/main/v1/responses", exo.base))
                    .json(&json!({"model":"m","stream":true,"input":"hello"}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status(), 403);
                assert!(!answer.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .contains("event-stream"));
            })
        },
    );
}

#[test]
fn gemini_stream_and_json_array_clients_survive_cross_protocol_failover() {
    run(
        "gemini_stream_and_json_array_clients_survive_cross_protocol_failover",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    cfg.failover_queue = vec!["chat".into()];
                    let main = cfg.providers.get_mut("main").unwrap();
                    main.protocol = "gemini".into();
                    main.keys = vec!["http-401".into()];
                    cfg.providers.get_mut("chat").unwrap().keys = vec!["chat-stream".into()];
                });
                for suffix in ["?alt=sse&key=local-client", "?key=local-client"] {
                    let answer = exo
                        .http
                        .post(format!(
                            "{}/p/main/v1beta/models/m:streamGenerateContent{suffix}",
                            exo.base
                        ))
                        .header("x-goog-api-key", "local-client")
                        .json(&json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]}))
                        .send()
                        .await
                        .unwrap();
                    let ct = answer.headers()["content-type"]
                        .to_str()
                        .unwrap()
                        .to_owned();
                    let body = answer.text().await.unwrap();
                    assert!(body.contains("ready"), "{ct} {body}");
                    if suffix.contains("alt=sse") {
                        assert!(ct.starts_with("text/event-stream") && body.contains("data:"));
                    } else {
                        assert!(ct.starts_with("application/json"));
                        assert!(serde_json::from_str::<Value>(&body).unwrap().is_array());
                    }
                }
            })
        },
    );
}

#[test]
fn the_codex_watcher_and_plugin_route_choose_the_protocol_before_cache_lookup() {
    run(
        "the_codex_watcher_and_plugin_route_choose_the_protocol_before_cache_lookup",
        || {
            block_on(async {
                let exo = Exo::start().await;
                let root = crate::config::data_dir().join("plugins");
                let plugin = root.join("select-route");
                std::fs::create_dir_all(&plugin).unwrap();
                std::fs::write(
                    plugin.join("exo-plugin.json"),
                    r#"{
                "slug":"select-route","name":"Select route","capabilities":["provider.route"],
                "routes":[{"model_regex":"^via/([^/]+)/(.+)$","path_prefix":"messages",
                    "provider_capture":1,"model_capture":2},
                    {"model_regex":"^m$","path_prefix":"responses","provider":"down"}]
            }"#,
                )
                .unwrap();
                *exo.state.plugins.lock().unwrap() = crate::plugins::Catalog::load_from(&root);
                exo.state.update_config(|cfg| {
                    cfg.auto_failover = false;
                    cfg.plugins.enabled = true;
                    cfg.external_cache_enabled = true;
                    cfg.privacy_filter_enabled = false;
                });
                let select = |provider: &str| {
                    let file = crate::config::codex_config_path();
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, format!(
                    "model_provider = \"custom\"\n[model_providers.custom]\nbase_url = \"{}/p/{provider}/v1\"\n", exo.base
                )).unwrap();
                    exo.state.codex_watcher.lock().unwrap().invalidate();
                };
                let send = |agent: &str, path: &str, model: &str| {
                    exo.http.post(format!("{}{path}", exo.base))
                    .header("user-agent", agent)
                    .json(&json!({"model":model, "messages":[{"role":"user","content":"hi"}], "max_tokens":20})).send()
                };
                for (provider, agent, url, model, expected, endpoint, hit) in [
                    (
                        "chat",
                        "other",
                        "/v1/messages",
                        "m",
                        "main",
                        "responses",
                        false,
                    ),
                    (
                        "chat",
                        "codex",
                        "/v1/messages",
                        "m",
                        "chat",
                        "chat/completions",
                        false,
                    ),
                    (
                        "claude",
                        "codex",
                        "/v1/messages",
                        "m",
                        "claude",
                        "messages",
                        false,
                    ),
                    (
                        "chat",
                        "codex",
                        "/v1/messages",
                        "m",
                        "chat",
                        "chat/completions",
                        true,
                    ),
                    (
                        "claude",
                        "codex",
                        "/p/main/v1/messages",
                        "m",
                        "main",
                        "responses",
                        false,
                    ),
                    (
                        "claude",
                        "codex",
                        "/v1/messages",
                        "via/chat/m",
                        "chat",
                        "chat/completions",
                        false,
                    ),
                    (
                        "main",
                        "codex",
                        "/v1/messages",
                        "via/chat/m",
                        "chat",
                        "chat/completions",
                        true,
                    ),
                ] {
                    select(provider);
                    exo.calls.lock().unwrap().clear();
                    let writes = || {
                        exo.state
                            .external_cache_writes
                            .load(std::sync::atomic::Ordering::Relaxed)
                    };
                    let before = writes();
                    let resp = send(agent, url, model).await.unwrap();
                    assert_eq!(resp.status(), 200, "{provider} {agent} {url} {model}");
                    assert_eq!(
                        resp.headers()["x-exo-cache"],
                        if hit { "HIT" } else { "MISS" }
                    );
                    let answer: Value = resp.json().await.unwrap();
                    assert_eq!(answer["type"], "message");
                    assert_eq!(
                        answer["content"][0]["text"],
                        format!("answer from key-{expected}")
                    );
                    let calls = exo.calls.lock().unwrap().clone();
                    if hit {
                        assert!(calls.is_empty());
                    } else {
                        assert_eq!(calls.len(), 1);
                        assert_eq!(calls[0].model, "m");
                        assert_eq!(calls[0].path, format!("/{expected}/v1/{endpoint}"));
                        tokio::time::timeout(std::time::Duration::from_secs(5), async {
                            while writes() == before {
                                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                            }
                        })
                        .await
                        .unwrap();
                    }
                    assert_eq!(exo.state.config_snapshot().default_provider, "main");
                }
                exo.calls.lock().unwrap().clear();
                let missing = send("other", "/v1/messages", "via/missing/m")
                    .await
                    .unwrap();
                assert!(missing.status().is_client_error());
                assert!(exo.calls.lock().unwrap().is_empty());
            })
        },
    )
}

#[test]
fn a_native_gemini_relay_uses_bearer_auth_after_negotiating_responses() {
    run(
        "a_native_gemini_relay_uses_bearer_auth_after_negotiating_responses",
        || {
            block_on(async {
                let exo = Exo::start().await;
                exo.state.update_config(|cfg| {
                    let main = cfg.providers.get_mut("main").unwrap();
                    main.protocol = "auto".into();
                    main.stealth_protocol_retry = true;
                    main.base_url.push_str("beta");
                    main.keys = vec!["key-responses-only".into()];
                    cfg.auto_failover = false;
                });
                let res = exo
                    .http
                    .post(format!(
                        "{}/v1beta/models/m:generateContent?key=local",
                        exo.base
                    ))
                    .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(res.status(), 200);
                let answer: Value = res.json().await.unwrap();
                assert_eq!(
                    answer["candidates"][0]["content"]["parts"][0]["text"],
                    "answer from key-responses-only"
                );
                let calls = exo.calls.lock().unwrap().clone();
                assert_eq!(calls.len(), 2);
                assert!(calls[0].path.ends_with(":generateContent"));
                assert!(calls[1].path.ends_with("/responses"));
            })
        },
    )
}
