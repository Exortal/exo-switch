use super::*;
use crate::app_settings::tests::{fresh_profile, isolated_at};
use axum::http::{header, Uri};
use axum::Router;

type Log = Arc<Mutex<Vec<(String, HeaderMap)>>>;

/// A provider on this PC that answers each path as told and writes down who asked.
async fn provider(answers: &'static [(&'static str, u16, &'static str)]) -> (String, Log) {
    let log = Log::default();
    let seen = log.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        seen.lock().unwrap().push((uri.path().into(), headers));
        async move {
            let hit = answers.iter().find(|(path, ..)| *path == uri.path());
            let (code, body) = hit.map_or((404, "<html>"), |(_, code, body)| (*code, *body));
            (StatusCode::from_u16(code).unwrap(), body).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), log)
}

fn entry(mut value: Value) -> ProviderEntry {
    value["name"] = json!("Test");
    serde_json::from_value(value).unwrap()
}

fn state(providers: Value) -> Arc<AppState> {
    with_setting(providers, true)
}

fn with_setting(mut providers: Value, show_balances: bool) -> Arc<AppState> {
    providers
        .as_object_mut()
        .unwrap()
        .values_mut()
        .for_each(|p| {
            p["name"] = json!("Test");
            if p["stealth_mode"].is_null() {
                p["stealth_mode"] = json!(false);
            }
        });
    AppState::new(
        serde_json::from_value(json!({ "providers": providers, "show_balances": show_balances }))
            .unwrap(),
    )
}

/// Asks for the list until the background round is over.
async fn settled(state: &Arc<AppState>) -> Value {
    for _ in 0..400 {
        let all = list(State(state.clone())).await.0;
        if all["checking"] == false {
            return all["items"].clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the round never ended");
}

fn asked(log: &Log) -> usize {
    log.lock().unwrap().len()
}

/// Reads an answer as the provider at `base` would give it, trying its addresses in order.
fn told(base: &str, answer: Value) -> Report {
    let asks = read::known(base).unwrap_or_else(|| panic!("{base} is not known"));
    report(
        asks.iter()
            .find_map(|a| (a.read)(&answer))
            .unwrap_or_else(|| panic!("{base} can't read {answer}")),
    )
}

fn windows(r: &Report) -> Vec<(&str, f64, Option<i64>)> {
    r.found
        .windows
        .iter()
        .map(|w| (w.name.as_str(), w.left, w.resets_at))
        .collect()
}

#[test]
fn reads_money_from_every_known_provider() {
    let cases = [
        (
            "https://api.deepseek.com/v1",
            json!({"balance_infos": [{"currency": "CNY", "total_balance": "0.00"}, {"currency": "USD", "total_balance": "12.40"}]}),
            "$12.40",
        ),
        (
            "https://openrouter.ai/api/v1",
            json!({"data": {"total_credits": 20, "total_usage": 7.5}}),
            "$12.50",
        ),
        (
            "https://openrouter.ai/api/v1",
            json!({"data": {"limit": 10, "limit_remaining": 2.25, "usage": 90}}),
            "$2.25",
        ),
        (
            "https://api.siliconflow.cn/v1",
            json!({"data": {"totalBalance": "88.8"}}),
            "¥88.80",
        ),
        (
            "https://api.siliconflow.com/v1",
            json!({"data": {"totalBalance": "8.8"}}),
            "$8.80",
        ),
        (
            "https://api.moonshot.cn/v1",
            json!({"data": {"available_balance": 49.5}}),
            "¥49.50",
        ),
        (
            "https://api.moonshot.ai/v1",
            json!({"data": {"available_balance": 4.5}}),
            "$4.50",
        ),
        (
            "https://api.novita.ai/openai/v1",
            json!({"availableBalance": "123400"}),
            "$12.34",
        ),
        (
            "https://api.stepfun.com/v1",
            json!({"balance": 30}),
            "¥30.00",
        ),
        (
            "https://api.xiaomimimo.com/v1",
            json!({"balance_infos": [{"currency": "CNY", "total_available": "20", "frozen_balance": "5"}]}),
            "¥15.00",
        ),
        (
            "https://open.bigmodel.cn/api/paas/v4",
            json!({"success": true, "data": {"availableBalance": 9.5}}),
            "¥9.50",
        ),
        (
            "https://api.z.ai/api/paas/v4",
            json!({"data": {"balance": "3"}}),
            "$3.00",
        ),
    ];
    for (base, answer, display) in cases {
        assert_eq!(told(base, answer).display, display, "{base}");
    }
}

#[test]
fn reads_plans_with_what_is_left_and_when_they_start_again() {
    const AT: i64 = 1_800_000_000;
    const MS: i64 = AT * 1000;
    let iso = "2027-01-15T08:00:00Z";
    let both = vec![("5 hours", 80.0, Some(AT)), ("Week", 25.0, Some(AT))];
    let cases = [
        (
            "https://api.kimi.com/coding/v1",
            json!({"limits": [{"detail": {"limit": "100", "remaining": "80", "resetTime": iso}}], "usage": {"limit": 200, "remaining": 50, "resetTime": iso}}),
        ),
        (
            "https://api.kimi.ai/coding/",
            json!({"usages": {"limit_5h": {"used_ratio": 0.2, "reset_time": iso}, "limit_7d": {"used_ratio": "0.75", "reset_time": AT}}}),
        ),
        (
            "https://api.z.ai/api/coding/paas/v4",
            json!({"success": true, "data": {"limits": [{"type": "TIME_LIMIT", "percentage": 99}, {"type": "TOKENS_LIMIT", "unit": 3, "percentage": 20, "nextResetTime": MS}, {"type": "tokens_limit", "unit": 6, "percentage": 75, "nextResetTime": MS}]}}),
        ),
        (
            "https://api.minimax.io/v1",
            json!({"base_resp": {"status_code": 0}, "model_remains": [{"model_name": "video"}, {"model_name": "general", "current_interval_remaining_percent": 80, "end_time": MS, "current_weekly_status": 1, "current_weekly_remaining_percent": 25, "weekly_end_time": MS}]}),
        ),
        (
            "https://opencode.ai/zen/go/v1",
            json!({"usage": {"rolling": {"percent": 20, "resetsAt": iso}, "weekly": {"percent": 75, "resetsAt": iso}}}),
        ),
        (
            "https://ollama.com/v1",
            json!({"included": {"session": {"remaining_percent": 80, "resets_at": iso}, "weekly": {"remaining_percent": 25, "resets_at": iso}}}),
        ),
        (
            "https://api.stepfun.ai/step_plan/v1",
            json!({"plan": {"name": "Plus"}, "quota": {"windows": [{"id": "five_hour", "limited": true, "used_percent": 20, "resets_at_ms": MS}, {"id": "weekly", "limited": true, "used_percent": 75, "resets_at_ms": MS}, {"id": "weekly", "limited": false, "used_percent": 1}]}}),
        ),
    ];
    for (base, answer) in cases {
        let r = told(base, answer);
        assert_eq!(windows(&r), both, "{base}");
        // The fullest part is the one that stops the user.
        assert_eq!((r.display.as_str(), r.low), ("25% left", false), "{base}");
    }
    let month = told(
        "https://ollama.com",
        json!({"included": {"balance_usd": 1, "allowance_usd": 20, "period": {"until": iso}}}),
    );
    assert_eq!(
        (windows(&month), month.low),
        (vec![("Month", 5.0, Some(AT))], true)
    );
    let mimo = told(
        "https://token-plan-cn.xiaomimimo.com/v1",
        json!({"quota": {"total_credits": 100, "remaining_credits": 40}, "period": {"end_at": "2027-01-15 08:00:00"}}),
    );
    assert_eq!(windows(&mimo), [("Plan", 40.0, Some(AT))]);
}

#[test]
fn reads_signed_in_accounts() {
    let read = |asks: Vec<Ask>, v: Value| report((asks[0].read)(&v).unwrap());
    let chatgpt = read(
        read::chatgpt(),
        json!({"plan_type": "plus", "rate_limit": {"primary_window": {"used_percent": 30, "limit_window_seconds": 18000, "reset_at": 1_800_000_000}, "secondary_window": {"used_percent": 95.5, "limit_window_seconds": 604800}}}),
    );
    assert_eq!(
        windows(&chatgpt),
        [("5 hours", 70.0, Some(1_800_000_000)), ("Week", 4.5, None)]
    );
    assert_eq!(
        (chatgpt.found.plan.as_deref(), chatgpt.low),
        (Some("plus"), true)
    );
    let claude = read(
        read::claude(),
        json!({"five_hour": {"utilization": 12.0, "resets_at": null}, "seven_day": {"utilization": 40}, "seven_day_opus": null, "extra_usage": {"utilization": 1}}),
    );
    assert_eq!(
        windows(&claude),
        [("5 hours", 88.0, None), ("Week", 60.0, None)]
    );
}

/// An unexpected answer must never become "$0.00" or "100% left".
#[test]
fn strange_answers_are_never_shown_as_a_balance() {
    let odd = [
        json!({}),
        json!([]),
        json!(null),
        json!("ok"),
        json!({"data": {}}),
        json!({"data": null}),
        json!({"balance_infos": []}),
        json!({"balance_infos": [{"currency": "USD"}]}),
        json!({"success": false, "data": {"balance": 5}}),
        json!({"usage": {}, "limits": [{}], "included": {}, "quota": {"total_credits": 0, "used_credits": 0}}),
        json!({"base_resp": {"status_code": 1004}, "model_remains": [{"model_name": "general", "current_interval_remaining_percent": 50}]}),
        json!({"balance": "NaN", "availableBalance": "inf"}),
    ];
    let bases = [
        "https://api.deepseek.com",
        "https://openrouter.ai/api/v1",
        "https://api.siliconflow.cn/v1",
        "https://api.moonshot.ai/v1",
        "https://api.novita.ai/v3",
        "https://api.stepfun.com/v1",
        "https://api.stepfun.com/step_plan/v1",
        "https://api.xiaomimimo.com/v1",
        "https://token-plan-cn.xiaomimimo.com/v1",
        "https://api.kimi.com/coding/v1",
        "https://api.z.ai/api",
        "https://api.minimax.io/v1",
        "https://opencode.ai/inference/go/v1",
        "https://ollama.com/v1",
    ];
    let mut asks: Vec<Ask> = bases.iter().flat_map(|b| read::known(b).unwrap()).collect();
    asks.extend(
        read::relay("https://r.example/v1")
            .into_iter()
            .chain(read::chatgpt())
            .chain(read::claude()),
    );
    for a in &asks {
        for v in &odd {
            assert_eq!((a.read)(v), None, "{} read {v}", a.url);
        }
    }
}

/// Look-alike addresses are relays: their key must not go to the real provider.
#[test]
fn a_key_only_goes_to_its_own_provider() {
    for base in [
        "https://api.deepseek.com.relay.example/v1",
        "https://xapi.deepseek.com/v1",
        "https://relay.example/api.deepseek.com/v1",
        "https://relay.example/v1?to=https://api.deepseek.com",
        "http://api.deepseek.com/v1",
        "https://api.deepseek.com:8443/v1",
        "https://api.deepseek.com@relay.example/v1",
        "https://api.kimi.com/codingplus/v1",
        "https://api.moonshot.example",
        "",
        "nonsense",
    ] {
        assert!(read::known(base).is_none(), "{base}");
        for a in read::relay(base) {
            assert!(
                base.is_empty() || a.url.starts_with(base.trim_end_matches("/v1")),
                "{base} became {}",
                a.url
            );
        }
    }
    let same = |base: &str| {
        read::known(base)
            .unwrap()
            .into_iter()
            .all(|a| Url::parse(&a.url).unwrap().host_str() == Url::parse(base).unwrap().host_str())
    };
    assert!([
        "https://api.deepseek.com",
        "https://api.z.ai/api",
        "https://open.bigmodel.cn/api",
        "https://api.kimi.ai/coding",
        "https://API.MiniMax.io/v1",
        "https://openrouter.ai/api/v1"
    ]
    .into_iter()
    .all(same));
}

#[test]
fn your_own_headers_stay_with_the_address_they_were_made_for() {
    let e = entry(
        json!({"base_url": "https://api.minimax.cn/v1", "keys": ["k"], "extra_headers": {"x-team": "secret"}}),
    );
    assert!(read::known(&e.base_url).unwrap()[0]
        .url
        .starts_with("https://api.minimax.cn/"));
    let other = &read::known("https://api.minimaxi.com/v1").unwrap()[0];
    let headers = key_headers(&e, "k", other);
    assert!(headers.get("x-team").is_none() && headers.get(AUTHORIZATION).is_none());
    assert_eq!(
        key_headers(&e, "k", &read::relay(&e.base_url)[0])["x-team"],
        "secret"
    );
    // Zhipu wants the key alone.
    let glm = entry(json!({"base_url":"https://api.z.ai/api", "keys":["k"]}));
    assert_eq!(
        key_headers(&glm, "k", &read::known("https://api.z.ai/api").unwrap()[0])[AUTHORIZATION],
        "k"
    );
}

#[tokio::test]
async fn relays_are_asked_in_turn_until_one_address_answers() {
    type Replies = &'static [(&'static str, u16, &'static str)];
    let cases: [(Replies, &str); 5] = [
        (
            &[(
                "/v1/usage",
                200,
                r#"{"isValid":true,"remaining":6.5,"unit":"USD","planName":"Pro"}"#,
            )],
            "$6.50",
        ),
        (
            &[
                ("/v1/usage", 200, "<html>"),
                (
                    "/api/usage/token/",
                    200,
                    r#"{"code":true,"data":{"unlimited_quota":false,"total_available":1000000,"total_granted":5000000}}"#,
                ),
            ],
            "$2.00",
        ),
        (
            &[(
                "/v1/credits",
                200,
                r#"{"data":{"total_credits":3,"total_usage":3.5}}"#,
            )],
            "-$0.50",
        ),
        (
            &[(
                "/v1/dashboard/billing/credit_grants",
                200,
                r#"{"total_available":0.4,"total_granted":5}"#,
            )],
            "$0.40",
        ),
        (
            &[
                ("/api/usage/token/", 401, "{}"),
                ("/api/user/self", 200, r#"{"data":{"quota":500000}}"#),
            ],
            "$1.00",
        ),
    ];
    for (answers, display) in cases {
        let (base, log) = provider(answers).await;
        let state = state(
            json!({"r": {"base_url": base, "keys": ["", " key-1 ", "key-2"], "extra_headers": {"x-team": "a"}, "user_agent": "mine/1"}}),
        );
        let items = settled(&state).await;
        assert_eq!(
            (&items["r"]["display"], &items["r"]["ok"]),
            (&json!(display), &json!(true))
        );
        let log = log.lock().unwrap();
        assert!(log
            .iter()
            .all(|(_, h)| h[header::AUTHORIZATION] == "Bearer key-1"
                && h["x-team"] == "a"
                && h[USER_AGENT] == "mine/1"));
    }
}

#[tokio::test]
async fn asks_once_and_then_rests() {
    let (good, asked_good) = provider(&[("/v1/usage", 200, r#"{"remaining":5}"#)]).await;
    let (none, asked_none) = provider(&[]).await;
    let state = state(
        json!({"good": {"base_url": good, "keys": ["k"]}, "none": {"base_url": none, "keys": ["k"]}}),
    );
    let items = settled(&state).await;
    assert_eq!(
        (&items["good"]["status"], &items["none"]["status"]),
        (&json!("ok"), &json!("not_shared"))
    );
    let before = (asked(&asked_good), asked(&asked_none));
    for _ in 0..5 {
        settled(&state).await;
    }
    assert_eq!((asked(&asked_good), asked(&asked_none)), before);
    assert_eq!(before.0, 1);
    // Later, only the one that shares something is due again.
    let cfg = state.config_snapshot();
    let soon = now() + FRESH_SECS;
    assert!(
        state.balances.due("good", &cfg.providers["good"], soon)
            && !state.balances.due("none", &cfg.providers["none"], soon)
    );
    assert!(state
        .balances
        .due("none", &cfg.providers["none"], now() + NOT_SHARED_SECS));
}

/// Careful mode is on unless the user turns it off.
#[test]
fn careful_relays_wait_for_one_press_and_are_remembered() {
    isolated_at(
        "balance::tests::careful_relays_wait_for_one_press_and_are_remembered",
        || {
            fresh_profile();
            tokio::runtime::Runtime::new().unwrap().block_on(async {
            assert!(entry(json!({"base_url": "https://r.example"})).stealth_mode);
            let (base, log) = provider(&[("/v1/usage", 200, r#"{"remaining":5}"#)]).await;
            let (none, _) = provider(&[]).await;
            let state = state(json!({"careful": {"base_url": base, "keys": ["k"], "stealth_mode": true}, "none": {"base_url": none, "keys": ["k"], "stealth_mode": true}, "empty": {"base_url": base, "keys": [" "]}}));
            assert_eq!(settled(&state).await, json!({}));
            assert_eq!(asked(&log), 0);
            let press = |pid: &str| one(State(state.clone()), Path(pid.to_owned()));
            assert_eq!(press("gone").await.status(), StatusCode::NOT_FOUND);
            for pid in ["careful", "none", "empty"] {
                assert_eq!(press(pid).await.status(), StatusCode::OK);
            }
            let items = settled(&state).await;
            assert_eq!(["careful", "none", "empty"].map(|p| items[p]["status"].clone()), ["ok", "not_shared", "no_key"]);
            assert_eq!(asked(&log), 1);
            // The next start of Exo knows it.
            let saved = crate::config::load_config();
            assert_eq!(saved.balance_providers.iter().collect::<Vec<_>>(), ["careful"]);
            let items = settled(&AppState::new(saved)).await;
            assert_eq!((&items["careful"]["display"], items.as_object().unwrap().len()), (&json!("$5.00"), 1));
        });
        },
    );
}

#[test]
fn official_addresses_are_asked_even_in_careful_mode_but_accounts_are_not() {
    let mut cfg = ProxyConfig::default();
    cfg.sessions.test_insert(CODEX, "slot", "synthetic", None);
    let careful = |base: &str| entry(json!({"base_url": base, "keys": ["k"]}));
    assert!(may_ask(&cfg, "a", &careful("https://api.deepseek.com/v1")));
    // No request is sent for these; the page only gets the reason.
    assert!(may_ask(&cfg, "a", &careful("https://api.openai.com/v1")));
    assert!(!may_ask(&cfg, "a", &careful("https://relay.example/v1")));
    let account =
        entry(json!({"base_url": crate::auth_import::CODEX_BASE, "protocol": "responses"}));
    assert!(cfg.sessions.slots(CODEX, &account).is_some() && !may_ask(&cfg, CODEX, &account));
    cfg.balance_providers.insert(CODEX.into());
    assert!(may_ask(&cfg, CODEX, &account));
}

#[tokio::test]
async fn nothing_is_asked_while_the_setting_is_off() {
    let (base, log) = provider(&[]).await;
    let state = with_setting(json!({"r": {"base_url": base, "keys": ["k"]}}), false);
    assert_eq!(settled(&state).await, json!({}));
    assert_eq!(asked(&log), 0);
}

#[tokio::test]
async fn quota_labels_and_error_details_do_not_echo_sent_credentials() {
    for status in [200, 400, 401, 500] {
        let answers: &'static [(&str, u16, &str)] = match status {
            200 => &[(
                "/v1/usage",
                200,
                r#"{"remaining":4,"unit":"unittoken","planName":"Echo example-token"}"#,
            )],
            400 => &[("/v1/usage", 400, "example-token")],
            401 => &[("/v1/usage", 401, "Bearer example-token")],
            _ => &[("/v1/usage", 500, "example-token")],
        };
        let (base, _) = provider(answers).await;
        let exo = state(
            json!({"r":{"base_url":base, "keys":["example-token"], "extra_headers":{"x-unit":"unittoken"}}}),
        );
        let items = settled(&exo).await;
        assert_eq!(items["r"]["ok"], status == 200);
        let raw = items.to_string();
        assert!(!raw.contains("example-token") && !raw.contains("unittoken"));
    }
}

#[tokio::test]
async fn a_busy_provider_keeps_its_last_figures_and_gets_no_more_questions() {
    let (base, log) = provider(&[("/v1/usage", 429, "{}")]).await;
    let e = entry(json!({"base_url": base, "keys": ["k"]}));
    let state = state(json!({"r": {"base_url": base, "keys": ["k"]}}));
    let old = Report {
        checked_at: 5,
        ..report(
            told(
                "https://api.moonshot.ai",
                json!({"data": {"available_balance": 4}}),
            )
            .found,
        )
    };
    state.balances.put("r", &e, old);
    let items = settled(&state).await;
    assert_eq!(
        (&items["r"]["display"], &items["r"]["checked_at"]),
        (&json!("$4.00"), &json!(5))
    );
    assert_eq!(items["r"]["ok"], false);
    assert_eq!(items["r"]["status"], "unreachable");
    assert!(items["r"]["detail"]
        .as_str()
        .unwrap()
        .contains("didn't answer"));
    assert_eq!(asked(&log), 1);
    assert!(!state.balances.due("r", &e, now()));
}

#[tokio::test]
async fn a_new_key_or_address_forgets_the_old_figures() {
    let state = state(
        json!({"r": {"base_url": "https://careful.example/v1", "keys": ["new"], "stealth_mode": true}}),
    );
    let old = entry(json!({"base_url": "https://careful.example/v1", "keys": ["old"]}));
    state.balances.put(
        "r",
        &old,
        report(
            told(
                "https://api.moonshot.ai",
                json!({"data": {"available_balance": 4}}),
            )
            .found,
        ),
    );
    assert_eq!(settled(&state).await, json!({}));
}

#[tokio::test]
async fn a_huge_answer_is_dropped() {
    let huge: &'static str = Box::leak(
        format!(r#"{{"remaining":5,"x":"{}"}}"#, "a".repeat(MAX_ANSWER)).into_boxed_str(),
    );
    let answers: &'static [(&str, u16, &str)] = Box::leak(Box::new([("/v1/usage", 200, huge)]));
    let (base, _) = provider(answers).await;
    let state = state(json!({"r": {"base_url": base, "keys": ["k"]}}));
    assert_eq!(settled(&state).await["r"]["status"], "not_shared");
}

/// A refusal of a known provider is a reason of its own, and no answer shows the key.
#[tokio::test]
async fn says_when_the_key_is_refused() {
    let (base, _) = provider(&[("/a", 403, "key-1 is bad"), ("/b", 401, "")]).await;
    let ask = |path: &str| Ask {
        url: base.replace("/v1", path),
        auth: Auth::Bearer,
        read: |_| None,
    };
    let e = entry(json!({"base_url": base, "keys": ["key-1"]}));
    let client = reqwest::Client::new();
    let r = ask_all(&client, &[ask("/a"), ask("/b")], true, |a| {
        key_headers(&e, "key-1", a)
    })
    .await;
    assert_eq!(r.status, Status::Refused);
    assert!(!serde_json::to_string(&r).unwrap().contains("key-1"));
    let gone = Ask {
        url: "http://127.0.0.1:1/".into(),
        auth: Auth::Bearer,
        read: |_| None,
    };
    assert_eq!(
        ask_all(&client, &[gone], true, |_| HeaderMap::new())
            .await
            .status,
        Status::Unreachable
    );
}

#[test]
fn makers_that_share_nothing_are_not_tried_like_relays() {
    assert!(
        shares_nothing("https://api.openai.com/v1")
            && shares_nothing("https://api.anthropic.com/v1")
    );
    assert!(
        !shares_nothing("https://relay.example/v1")
            && !shares_nothing("http://127.0.0.1:8080/v1")
            && !shares_nothing("http://localhost:3000/v1")
    );
}

#[test]
fn quota_dry_run_selects_only_one_import_position() {
    isolated_at(
        "balance::tests::quota_dry_run_selects_only_one_import_position",
        || {
            fresh_profile();
            let mut cfg: ProxyConfig =
                serde_json::from_value(json!({"providers":{"codex-session":{
            "name":"Codex","base_url":crate::auth_import::CODEX_BASE,"protocol":"responses"}}}))
                .unwrap();
            for n in 1..=2 {
                cfg.sessions.test_insert(
                    CODEX,
                    &format!("slot-{n}"),
                    "fixture-token",
                    Some("private-account"),
                );
            }
            let state = AppState::new(cfg.clone());
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                let select = |account| json!({"provider":CODEX,"account":account,"dryRun":true});
                for n in [0, 3] {
                    assert!(plugin_quota(&state, &cfg, &select(n)).await.is_err());
                }
                assert_eq!(
                    plugin_quota(&state, &cfg, &select(2)).await.unwrap(),
                    select(2)
                );
            });
        },
    );
}
