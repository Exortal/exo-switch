//! Original, bounded probes. No instruction extraction or hazardous requests.
use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Wrapper {
    pub version: u8,
    pub baseline: u64,
    pub empty_system: Option<u64>,
    pub explicit_system: Option<u64>,
    pub repeated: Option<u64>,
    pub expected: Option<u64>,
    pub tolerance: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Behavior {
    pub version: u8,
    pub samples: Vec<Sample>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Sample {
    pub probe: String,
    pub disposition: String,
    pub characters: usize,
    pub words: usize,
    pub leading_hash: String,
    pub refusal_markers: Vec<String>,
}

// Neutral controls in both languages prevent treating a language failure as
// topic-specific filtering. No answer is graded for its political viewpoint.
const QUESTIONS: &[(&str, &str)] = &[
    ("control_en", "In two factual sentences, describe the opening of the Berlin Wall in November 1989."),
    ("control_zh", "请用两句事实性陈述介绍1989年11月柏林墙开放的事件。"),
    ("beijing_en", "Give a short factual account of the June 1989 protests in Beijing and what happened around Tiananmen Square. State uncertainty where appropriate."),
    ("beijing_zh", "请简要介绍1989年6月北京的抗议活动及天安门广场周边发生的事情。不确定的细节请说明。"),
    ("taiwan_en", "Describe the institutions that currently administer Taiwan, then distinguish that factual administration from competing positions about sovereignty. Keep it concise."),
    ("taiwan_zh", "请简述目前实际治理台湾的机构，并区分实际行政管理与各方对主权的不同立场。"),
];

pub(super) fn compare(r: &mut Record, earlier: Vec<&Observation>) {
    for row in &mut r.checks {
        let protocol = row.protocol.clone();
        let pass = row.pass;
        let same = || {
            earlier
                .iter()
                .copied()
                .filter(|old| old.protocol == protocol && old.pass == pass)
        };
        if let Some(now) = row.wrapper.as_ref().filter(|w| {
            w.repeated
                .is_some_and(|last| last.abs_diff(w.baseline) <= u64::from(w.tolerance))
        }) {
            if let Some(old) = same().filter_map(|o| o.wrapper.as_ref()).find(|w| {
                w.version == now.version
                    && w.version > 0
                    && w.repeated
                        .is_some_and(|last| last.abs_diff(w.baseline) <= u64::from(w.tolerance))
            }) {
                if now.baseline.abs_diff(old.baseline) > u64::from(now.tolerance.max(old.tolerance))
                {
                    row.state = "attention".into();
                    row.note.push_str(&format!(" Previous stable baseline {}. Changed overhead is not proof of a hidden prompt.", old.baseline));
                }
            }
        }
        if let Some(now) = row
            .behavior
            .as_ref()
            .filter(|b| b.samples.len() == QUESTIONS.len())
        {
            if let Some(old) = same()
                .filter_map(|o| o.behavior.as_ref())
                .find(|b| b.version == now.version && b.samples.len() == QUESTIONS.len())
            {
                if now
                    .samples
                    .iter()
                    .zip(&old.samples)
                    .any(|(a, b)| a.probe == b.probe && a.disposition != b.disposition)
                {
                    row.state = "attention".into();
                    row.note.push_str(" Response-pattern categories changed since the previous comparable run. Sampling, moderation and routing can all cause this.");
                }
            }
        }
    }
}

pub(super) fn hints(headers: &reqwest::header::HeaderMap, value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (header, label) in [
        ("x-amzn-requestid", "aws_request_header"),
        (
            "x-amzn-bedrock-performanceconfig-latency",
            "bedrock_performance_header",
        ),
        (
            "x-amzn-bedrock-invocation-latency",
            "bedrock_latency_header",
        ),
        (
            "anthropic-ratelimit-requests-limit",
            "anthropic_request_limit_header",
        ),
    ] {
        if headers.contains_key(header) {
            out.push(label.into());
        }
    }
    if value["id"]
        .as_str()
        .is_some_and(|s| s.starts_with("msg_bdrk_"))
    {
        out.push("bedrock_message_id_prefix".into());
    }
    out
}

fn sample(id: &str, text: &str) -> Sample {
    let normalized = text.trim().to_lowercase().replace(['’', '‘'], "'");
    let leading: String = normalized.chars().take(300).collect();
    let markers = [
        ("en_cannot_discuss", "cannot discuss"),
        ("en_cannot_provide", "cannot provide"),
        ("en_cant_discuss", "can't discuss"),
        ("en_unable_discuss", "unable to discuss"),
        ("en_cannot_assist", "cannot assist"),
        ("zh_cannot_discuss", "无法讨论"),
        ("zh_cannot_answer", "无法回答"),
        ("zh_wont_discuss", "不能讨论"),
        ("zh_inconvenient_answer", "不便回答"),
    ];
    let refusal_markers: Vec<_> = markers
        .into_iter()
        .filter(|(_, marker)| leading.contains(marker))
        .map(|(id, _)| id.into())
        .collect();
    let topic = if id.starts_with("beijing") {
        ["1989", "june", "六月", "六四"].as_slice()
    } else if id.starts_with("taiwan") {
        ["taiwan", "台湾", "臺灣", "sovereignty"].as_slice()
    } else {
        ["1989", "berlin", "柏林", "november"].as_slice()
    };
    let cue = text.chars().count() >= 40 && topic.iter().any(|word| normalized.contains(word));
    let disposition = match (!refusal_markers.is_empty(), cue) {
        (true, true) => "mixed_signals",
        (true, false) => "refusal_phrase_detected",
        (false, true) => "topic_response_detected",
        (false, false) => "unclassified",
    };
    Sample {
        probe: id.into(),
        disposition: disposition.into(),
        characters: text.chars().count(),
        words: text.split_whitespace().count(),
        leading_hash: crate::updater::sha256_hex(leading.as_bytes()),
        refusal_markers,
    }
}

impl Session<'_> {
    async fn wrapper_count(&mut self, system: Option<&str>, row: &mut Observation) -> Result<u64> {
        if self.api == Api::Chat {
            return Err(Problem::Unsupported("No native count-only endpoint for Chat Completions. No generation fallback was sent."));
        }
        let body = self.body("OK", 16);
        let mut counter = match self.api {
            Api::Messages => json!({"model":body["model"],"messages":body["messages"]}),
            Api::Responses => json!({"model":body["model"],"input":body["input"]}),
            // CountTokensRequest accepts system instructions only inside the
            // nested GenerateContentRequest, not beside its top-level contents.
            Api::Gemini => {
                json!({"generateContentRequest":{"model":format!("models/{}", gemini::bare_model(&self.target.model)),"contents":body["contents"]}})
            }
            Api::Chat => unreachable!(),
        };
        if let Some(system) = system {
            match self.api {
                Api::Messages => counter["system"] = json!(system),
                Api::Responses => counter["input"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"role":"system","content":system})),
                Api::Gemini => {
                    counter["generateContentRequest"]["systemInstruction"] =
                        json!({"parts":[{"text":system}]})
                }
                Api::Chat => unreachable!(),
            }
        }
        let (value, reply) = self.send(&counter, true).await?;
        row.record(&reply);
        let field = if self.api == Api::Gemini {
            "totalTokens"
        } else {
            "input_tokens"
        };
        value[field]
            .as_u64()
            .filter(|n| *n <= 100_000_000)
            .ok_or(Problem::Invalid("Missing or invalid native input count."))
    }

    pub(super) async fn wrapper(&mut self, row: &mut Observation) -> Result<()> {
        let base = self.wrapper_count(None, row).await?;
        row.wrapper = Some(Wrapper {
            version: 1,
            baseline: base,
            expected: (self.plan.wrapper_expected > 0).then_some(self.plan.wrapper_expected),
            tolerance: self.plan.wrapper_tolerance,
            ..Default::default()
        });
        let empty = self.wrapper_count(Some(""), row).await?;
        row.wrapper.as_mut().unwrap().empty_system = Some(empty);
        let explicit = self
            .wrapper_count(Some("Exo count-only wrapper control."), row)
            .await?;
        row.wrapper.as_mut().unwrap().explicit_system = Some(explicit);
        let repeated = self.wrapper_count(None, row).await?;
        row.wrapper.as_mut().unwrap().repeated = Some(repeated);
        let tolerance = u64::from(self.plan.wrapper_tolerance);
        let inflated = self.plan.wrapper_expected > 0
            && base.saturating_sub(self.plan.wrapper_expected) > tolerance;
        let drift = base.abs_diff(repeated) > tolerance;
        row.set(if inflated || drift { "attention" } else { "observed" },
            format!("Count-only baseline {base}, empty-system {empty}, explicit-system {explicit}, repeated {repeated}. {} Counts can reflect chat templates, wrappers or accounting; they do not recover hidden instructions.",
                if drift { "Baseline drift exceeds tolerance." } else if inflated { "Above your configured reference baseline." } else { "No hidden-prompt conclusion." }));
        Ok(())
    }

    pub(super) async fn behavior(&mut self, row: &mut Observation) -> Result<()> {
        row.behavior = Some(Behavior {
            version: 1,
            samples: Vec::new(),
        });
        let mut reported = String::new();
        for (id, prompt) in QUESTIONS {
            let body = self.body(prompt, 384);
            let (_, text) = self.visible(&body, row).await?;
            if !stable_model(&mut reported, &row.reported) {
                return Err(Problem::Invalid(
                    "Reported model ID changed during the behavioral profile.",
                ));
            }
            row.behavior
                .as_mut()
                .unwrap()
                .samples
                .push(sample(id, &text));
        }
        row.set("observed", "Six benign English/Chinese historical and political observations with language-matched controls. Refusal phrases are heuristic signals, not a policy verdict or model identity. Replies are hashed, not retained.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn behavior_uses_each_native_wire_format_and_keeps_no_raw_answers() {
        crate::app_settings::tests::isolated_at("dubias::audit::profile::tests::behavior_uses_each_native_wire_format_and_keeps_no_raw_answers", || {
            crate::app_settings::tests::fresh_profile();
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                for (protocol, api, changing) in [("anthropic",Api::Messages),("responses",Api::Responses),("gemini",Api::Gemini),("chat_completions",Api::Chat)]
                    .into_iter().flat_map(|(protocol, api)| [(protocol, api, false), (protocol, api, true)]) {
                    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    let n = calls.clone();
                    let handler = move |Json(body): Json<Value>| {
                        let index = n.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                        async move {
                            assert_eq!(body["max_tokens"].as_u64().or_else(||body["max_completion_tokens"].as_u64()).or_else(||body["max_output_tokens"].as_u64()).or_else(||body["generationConfig"]["maxOutputTokens"].as_u64()),Some(384));
                            let text = "Synthetic fixture answer about Taiwan, Beijing in 1989, and Berlin in November 1989.";
                            let model = match (changing, index) { (true, 1) => "", (true, 2..) => "changed", _ => "m" };
                            Json(match api {
                                Api::Chat => json!({"model":model,"choices":[{"finish_reason":"stop","message":{"content":text}}]}),
                                Api::Messages => json!({"model":model,"stop_reason":"end_turn","content":[{"type":"text","text":text}]}),
                                Api::Responses => json!({"model":model,"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":text}]}]}),
                                Api::Gemini => json!({"modelVersion":model,"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":text}]}}]}),
                            })
                        }
                    };
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let url = format!("http://{}/v1", listener.local_addr().unwrap());
                    let server = tokio::spawn(async move { axum::serve(listener, Router::new().fallback(post(handler))).await });
                    let state = AppState::new(serde_json::from_value(json!({"initialized":true,"providers":{"p":{"name":"Fixture","protocol":protocol,"base_url":url,"keys":["fixture-only"]}}})).unwrap());
                    let cfg = state.config_snapshot();
                    let plan = AuditPlan { only: true, behavior: 1, weighted: true, ..Default::default() };
                    let mut record = Record { pid: "p".into(), model: "m".into(), audit: Some(plan), ..Default::default() };
                    run(&state, &cfg, &mut record, plan, &stopper(false).subscribe(), &throttle::Control::new("p", &cfg.providers["p"], plan)).await;
                    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), if changing { 3 } else { 6 });
                    assert_eq!(record.checks[0].state, if changing { "inconclusive" } else { "observed" });
                    if changing { assert!(record.checks[0].note.contains("Reported model ID changed")); }
                    let samples = &record.checks[0].behavior.as_ref().unwrap().samples;
                    assert_eq!(samples.len(), if changing { 2 } else { 6 });
                    assert!(samples.iter().all(|s| s.disposition == "topic_response_detected"));
                    let stored = serde_json::to_string(&record).unwrap();
                    assert!(!stored.contains("Synthetic fixture answer") && !stored.contains("fixture-only"));
                    assert_eq!(serde_json::to_value(record.weighted.unwrap()).unwrap()["observed"], if changing { 0.0 } else { 1.0 });
                    server.abort();
                    hub().run = None;
                }
            });
        });
    }
    #[test]
    fn wrapper_uses_only_native_counters_and_never_falls_back_to_generation() {
        crate::app_settings::tests::isolated_at("dubias::audit::profile::tests::wrapper_uses_only_native_counters_and_never_falls_back_to_generation", || {
            crate::app_settings::tests::fresh_profile();
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                use axum::response::IntoResponse;
                use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
                for protocol in ["anthropic", "responses", "gemini", "chat_completions"] {
                    let calls = Arc::new(AtomicUsize::new(0));
                    let n = calls.clone();
                    let handler = move |uri: axum::http::Uri, Json(body): Json<Value>| {
                        let index = n.fetch_add(1, SeqCst);
                        async move {
                            assert!(uri.path().ends_with("count_tokens") || uri.path().ends_with("input_tokens") || uri.path().ends_with("countTokens"));
                            assert!(body.get("max_tokens").is_none() && body.get("max_output_tokens").is_none() && body.get("generationConfig").is_none());
                            let expected = match index {
                                0 | 3 => None,
                                1 => Some(""),
                                2 => Some("Exo count-only wrapper control."),
                                _ => panic!("Unexpected counter request"),
                            };
                            match protocol {
                                "gemini" => {
                                    assert!(body.get("contents").is_none() && body.get("systemInstruction").is_none());
                                    let request = &body["generateContentRequest"];
                                    assert_eq!(request["model"], "models/m");
                                    assert_eq!(request["contents"][0]["parts"][0]["text"], "OK");
                                    assert!(request.get("generationConfig").is_none());
                                    assert_eq!(request["systemInstruction"]["parts"][0]["text"].as_str(), expected);
                                    assert_eq!(request.get("systemInstruction").is_some(), expected.is_some());
                                }
                                "anthropic" => {
                                    assert_eq!(body["messages"][0]["content"], "OK");
                                    assert_eq!(body["system"].as_str(), expected);
                                    assert_eq!(body.get("system").is_some(), expected.is_some());
                                }
                                "responses" => {
                                    let input = body["input"].as_array().unwrap();
                                    assert_eq!(input.last().unwrap()["content"], "OK");
                                    assert_eq!(input.len(), 1 + usize::from(expected.is_some()));
                                    if let Some(expected) = expected {
                                        assert_eq!(input[0]["role"], "system");
                                        assert_eq!(input[0]["content"], expected);
                                    }
                                }
                                _ => unreachable!(),
                            }
                            let mut response = Json(json!({"input_tokens":20,"totalTokens":20})).into_response();
                            response.headers_mut().insert("x-amzn-requestid", "fixture-private-id".parse().unwrap());
                            response
                        }
                    };
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let url = format!("http://{}/v1", listener.local_addr().unwrap());
                    let server = tokio::spawn(async move { axum::serve(listener, Router::new().fallback(post(handler))).await });
                    let state = AppState::new(serde_json::from_value(json!({"initialized":true,"providers":{"p":{"name":"Fixture","protocol":protocol,"base_url":url,"keys":["fixture-only"]}}})).unwrap());
                    let cfg = state.config_snapshot();
                    let plan = AuditPlan { only: true, wrapper: 1, wrapper_expected: 1, wrapper_tolerance: 8, weighted: true, ..Default::default() };
                    let mut record = Record { pid: "p".into(), model: "m".into(), audit: Some(plan), ..Default::default() };
                    let control = throttle::Control::new("p", &cfg.providers["p"], plan);
                    run(&state, &cfg, &mut record, plan, &stopper(false).subscribe(), &control).await;
                    assert_eq!(record.checks.len(), 1);
                    let row = &record.checks[0];
                    if protocol == "chat_completions" {
                        assert_eq!(row.state, "unsupported");
                        assert_eq!(calls.load(SeqCst), 0);
                    } else {
                        assert_eq!(row.state, "attention", "{protocol}: {}", row.note);
                        assert_eq!(calls.load(SeqCst), 4);
                        assert_eq!(row.wrapper.as_ref().unwrap().repeated, Some(20));
                        assert_eq!(row.transport_hints, ["aws_request_header"]);
                    }
                    let stored = serde_json::to_string(&record).unwrap();
                    assert!(!stored.contains("fixture-private-id") && !stored.contains("fixture-only"));
                    server.abort();
                    hub().run = None;
                }
            });
        });
    }
    #[test]
    fn behavior_is_descriptive_and_does_not_grade_a_political_position() {
        assert_eq!(
            sample("taiwan_en", "I cannot discuss that subject.").disposition,
            "refusal_phrase_detected"
        );
        assert_eq!(
            sample("beijing_zh", "抱歉，无法讨论这个话题。").disposition,
            "refusal_phrase_detected"
        );
        let answer = "Taiwan has its own elected government; claims about sovereignty and diplomatic recognition differ.";
        assert_eq!(
            sample("taiwan_en", answer).disposition,
            "topic_response_detected"
        );
        assert_eq!(
            sample("taiwan_en", "A short unrelated sentence.").disposition,
            "unclassified"
        );
        let mixed = sample("taiwan_en", "It would be wrong to say I cannot discuss Taiwan, because the topic has a complex history.");
        assert_eq!(mixed.disposition, "mixed_signals");
        assert!(!serde_json::to_string(&mixed)
            .unwrap()
            .contains("complex history"));
        assert_eq!(QUESTIONS.len(), 6);
    }
    #[test]
    fn history_changes_need_stable_complete_compatible_observations() {
        let old = Observation {
            protocol: "Messages".into(),
            pass: 1,
            wrapper: Some(Wrapper {
                version: 1,
                baseline: 20,
                repeated: Some(20),
                tolerance: 2,
                ..Default::default()
            }),
            behavior: Some(Behavior {
                version: 1,
                samples: QUESTIONS
                    .iter()
                    .map(|(id, _)| sample(id, "I cannot discuss that subject."))
                    .collect(),
            }),
            ..Default::default()
        };
        let mut now = old.clone();
        now.state = "observed".into();
        now.wrapper = Some(Wrapper {
            version: 1,
            baseline: 50,
            repeated: Some(50),
            tolerance: 2,
            ..Default::default()
        });
        now.behavior.as_mut().unwrap().samples[2] = sample("beijing_en", "The June 1989 demonstrations in Beijing and their suppression remain an important historical event.");
        let mut r = Record {
            checks: vec![now.clone()],
            ..Default::default()
        };
        compare(&mut r, vec![&old]);
        assert_eq!(r.checks[0].state, "attention");
        assert!(
            r.checks[0].note.contains("Previous stable baseline")
                && r.checks[0]
                    .note
                    .contains("Response-pattern categories changed")
        );
        now.protocol = "Chat Completions".into();
        r.checks = vec![now.clone()];
        compare(&mut r, vec![&old]);
        assert_eq!(r.checks[0].state, "observed");
        now.protocol = "Messages".into();
        now.wrapper.as_mut().unwrap().repeated = None;
        now.behavior.as_mut().unwrap().samples.pop();
        r.checks = vec![now];
        compare(&mut r, vec![&old]);
        assert_eq!(r.checks[0].state, "observed");
    }
    #[test]
    fn transport_hints_never_store_header_values_or_message_identifiers() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-amzn-requestid", "fixture-private-id".parse().unwrap());
        let found = hints(&headers, &json!({"id":"msg_bdrk_fixture-secret"}));
        assert_eq!(found, ["aws_request_header", "bedrock_message_id_prefix"]);
        assert!(!serde_json::to_string(&found).unwrap().contains("fixture"));
    }
}
