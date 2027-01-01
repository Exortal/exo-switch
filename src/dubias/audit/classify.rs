//! Every bank sample uses the same wrapper and native request envelope.
use super::*;

impl Session<'_> {
    async fn classification_count(&mut self, prompt: &str) -> Result<(u64, Reply)> {
        let body = self.body(prompt, 256);
        if self.api == Api::Chat {
            let (value, reply) = self.send(&body, false).await?;
            reply.validate(false).map_err(Problem::Invalid)?;
            let tokens = input_tokens(self.api, &value)
                .ok_or(Problem::Invalid("Missing tokenizer input usage."))?;
            return Ok((tokens, reply));
        }
        let counter = match self.api {
            Api::Messages => json!({"model":body["model"], "messages":body["messages"]}),
            Api::Responses => json!({"model":body["model"], "input":body["input"]}),
            Api::Gemini => json!({"contents":body["contents"]}),
            Api::Chat => unreachable!(),
        };
        let (value, reply) = self.send(&counter, true).await?;
        let field = if self.api == Api::Gemini {
            "totalTokens"
        } else {
            "input_tokens"
        };
        let tokens = value[field]
            .as_u64()
            .filter(|n| *n > 0 && *n <= 100_000_000)
            .ok_or(Problem::Invalid(
                "Missing or invalid native tokenizer count.",
            ))?;
        Ok((tokens, reply))
    }

    pub(super) async fn classify(&mut self, row: &mut Observation) -> Result<()> {
        let mut stop = self.stop.clone();
        let bank = tokio::select! { biased;
            _ = stop.changed() => return Err(Problem::Stop),
            result = tokenizer::load() => match result {
                Ok(bank) => bank,
                Err(error) => { row.set("inconclusive", error); return Ok(()); }
            }
        };
        self.classify_with_bank(row, bank).await
    }

    async fn classify_with_bank(
        &mut self,
        row: &mut Observation,
        bank: Arc<tokenizer::Bank>,
    ) -> Result<()> {
        let mut stop = self.stop.clone();
        let control = bank.wrap("");
        let (baseline, first) = self.classification_count(&control).await?;
        row.record(&first);
        let mut reported = first.reported.clone();
        let mut classifier = Some(
            tokenizer::Classifier::new(bank, baseline, self.plan.classify)
                .map_err(|_| Problem::Invalid("Invalid tokenizer baseline or budget."))?,
        );
        let result = async {
            loop {
                // The complete 62-class posterior and adaptive planner are CPU
                // work. Do not block the HTTP runtime or the Stop operation.
                let mut owned = classifier.take().ok_or(Problem::Invalid("Tokenizer planner unavailable."))?;
                let work = tokio::task::spawn_blocking(move || {
                    let next = owned.next(); (owned, next)
                });
                let (returned, next) = tokio::select! { biased;
                    _ = stop.changed() => return Err(Problem::Stop),
                    result = work => result.map_err(|_| Problem::Invalid("Tokenizer planning failed."))?
                };
                classifier = Some(returned);
                let Some((index, prompt)) = next else { break; };
                let (tokens, reply) = self.classification_count(&prompt).await?;
                if !stable_model(&mut reported, &reply.reported) {
                    return Err(Problem::Invalid("Model ID changed during tokenizer sampling."));
                }
                let delta = i64::try_from(i128::from(tokens) - i128::from(baseline))
                    .map_err(|_| Problem::Invalid("Invalid tokenizer differential."))?;
                classifier.as_mut().unwrap().observe(index, delta).map_err(|_| Problem::Invalid("Invalid tokenizer observation."))?;
            }
            let (tokens, reply) = self.classification_count(&control).await?;
            if !stable_model(&mut reported, &reply.reported) {
                return Err(Problem::Invalid("Model ID changed on the repeated tokenizer baseline."));
            }
            classifier.as_mut().unwrap().baseline_again(tokens).map_err(|_| Problem::Invalid("Invalid repeated tokenizer baseline."))?;
            Ok(())
        }.await;
        let Some(classifier) = classifier else {
            return result;
        };
        let model = self.target.model.clone();
        let report = tokio::task::spawn_blocking(move || classifier.report(&model))
            .await
            .map_err(|_| Problem::Invalid("Tokenizer report failed."))?;
        let source = if self.api == Api::Chat {
            "Completion usage"
        } else {
            "Native input counter"
        };
        row.set(
            if report.attention() {
                "attention"
            } else {
                "observed"
            },
            format!("{source}. {} ", report.description()),
        );
        row.tokenizer_classification = serde_json::to_value(report).ok();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_settings::tests::{fresh_profile, isolated_at};
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn synthetic_bank_keeps_native_envelopes_and_controls_stable() {
        isolated_at("dubias::audit::classify::tests::synthetic_bank_keeps_native_envelopes_and_controls_stable", || {
            fresh_profile();
            tokio::runtime::Runtime::new().unwrap().block_on(check());
        });
    }

    async fn check() {
        for (api, protocol) in [
            (Api::Chat, "chat_completions"),
            (Api::Messages, "anthropic"),
            (Api::Responses, "responses"),
            (Api::Gemini, "gemini"),
        ] {
            let tainted = Arc::new(AtomicBool::new(false));
            let injected = tainted.clone();
            let handler = move |Json(body): Json<Value>| {
                let tainted = injected.load(Ordering::SeqCst);
                async move {
                    let text = match api {
                        Api::Chat | Api::Messages => {
                            body["messages"][0]["content"].as_str().unwrap()
                        }
                        Api::Responses => body["input"][0]["content"].as_str().unwrap(),
                        Api::Gemini => body["contents"][0]["parts"][0]["text"].as_str().unwrap(),
                    };
                    let sample = text
                        .strip_prefix("Reply OK.\n<")
                        .unwrap()
                        .strip_suffix('>')
                        .unwrap();
                    let tokens = 37
                        + if sample.is_empty() {
                            0
                        } else {
                            (sample
                                .strip_prefix("probe ")
                                .unwrap()
                                .parse::<u64>()
                                .unwrap()
                                + 1)
                                * 10
                        };
                    let value = if api == Api::Chat {
                        assert_eq!(body["max_completion_tokens"], 256);
                        Json(
                            json!({"model":"alpha","choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"OK"}}],"usage":{"prompt_tokens":tokens}}),
                        )
                    } else {
                        assert!(
                            body.get("max_tokens").is_none()
                                && body.get("stream").is_none()
                                && body.get("store").is_none()
                        );
                        Json(if api == Api::Gemini {
                            json!({"totalTokens":tokens})
                        } else {
                            json!({"input_tokens":tokens})
                        })
                    };
                    let mut response = value.into_response();
                    if tainted {
                        response
                            .headers_mut()
                            .insert("x-model", "fixture-only".parse().unwrap());
                    }
                    response
                }
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(listener, Router::new().fallback(post(handler)))
                    .await
                    .unwrap();
            });
            let state = AppState::new(serde_json::from_value(json!({"initialized":true,"providers":{"p":{"name":"Fixture","base_url":url,"protocol":protocol,"keys":["fixture-only"]}}})).unwrap());
            let cfg = state.config_snapshot();
            let (_tx, stop) = watch::channel(0);
            let mut session = Session {
                state: &state,
                cfg: &cfg,
                target: Target {
                    pid: "p".into(),
                    model: "alpha".into(),
                },
                auto: false,
                stop: &stop,
                api,
                agent: Agent::Provider,
                plan: AuditPlan {
                    classify: 8,
                    ..Default::default()
                },
                references: References::default(),
                control: &throttle::Control::new("p", &cfg.providers["p"], AuditPlan::default()),
                hints: Default::default(),
                requests: 0,
            };
            let mut row = Observation::default();
            session
                .classify_with_bank(&mut row, tokenizer::tests::bank())
                .await
                .unwrap();
            let r = row.tokenizer_classification.unwrap();
            assert_eq!(r["top"]["id"], "alpha");
            assert_eq!(r["baseline"], 37);
            assert_eq!(r["baseline_last"], 37);
            assert_eq!(r["baseline_drift"], false);
            assert_eq!(session.requests, r["samples"].as_array().unwrap().len() + 2);
            assert!(!r.to_string().contains("fixture-only"));
            tainted.store(true, Ordering::SeqCst);
            let mut private = Observation::default();
            let result = session
                .classify_with_bank(&mut private, tokenizer::tests::bank())
                .await;
            assert!(matches!(result, Err(Problem::Invalid(_))));
            assert!(!serde_json::to_string(&private)
                .unwrap()
                .contains("fixture-only"));
            server.abort();
        }
    }
}
