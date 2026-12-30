use super::*;
use crate::app_settings::tests::{fresh_profile, isolated_at};
use crate::features::{extract_usage_tokens_full, TokenUsage};
use rusqlite::Connection;

const HOMES: [&str; 11] = [
    "CLAUDE_CONFIG_DIR",
    "DSH_HOME",
    "PI_CODING_AGENT_DIR",
    "PI_CODING_AGENT_SESSION_DIR",
    "PI_CONFIG_DIR",
    "KIMI_CODE_HOME",
    "GROK_HOME",
    "XDG_DATA_HOME",
    "PI_PROFILE",
    "OMP_PROFILE",
    "HERMES_HOME",
];

/// Runs the test with its own empty home folder.
pub(super) fn run(name: &str, body: fn()) {
    isolated_at(
        &format!(
            "usage_sync::{}",
            if name.contains("::") {
                name.to_string()
            } else {
                format!("tests::{name}")
            }
        ),
        body,
    );
}

pub(super) fn home() -> PathBuf {
    for var in HOMES {
        std::env::remove_var(var);
    }
    fresh_profile()
}

pub(super) fn put(home: &Path, file: &str, lines: &[Value]) {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(path, text).unwrap();
}

pub(super) fn ask(q: UsageQuery) -> Value {
    UsageSyncStore::with_all_fixtures().query(&q)
}

fn all() -> Value {
    ask(UsageQuery {
        range: "all".into(),
        ..Default::default()
    })
}

/// Requests, new input, cached input, output.
fn totals(v: &Value) -> [u64; 4] {
    let requests = if v["total_requests"].is_u64() {
        &v["total_requests"]
    } else {
        &v["requests"]
    };
    [
        requests,
        &v["fresh_input"],
        &v["cached_input"],
        &v["output_tokens"],
    ]
    .map(|n| n.as_u64().unwrap())
}

pub(super) fn now() -> i64 {
    Local::now().timestamp() - 3600
}

fn stamp(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0).unwrap().to_rfc3339()
}

pub(super) fn claude(id: &str, ts: i64, usage: [u64; 4]) -> Value {
    let [input, read, written, output] = usage;
    json!({"type":"assistant","timestamp":stamp(ts),"message":{"id":id,"model":"claude-opus-5-6","usage":{
        "input_tokens":input,"cache_read_input_tokens":read,"cache_creation_input_tokens":written,"output_tokens":output}}})
}

pub(super) fn codex(ts: i64, total: [u64; 3], last: [u64; 3]) -> Value {
    let usage =
        |[i, c, o]: [u64; 3]| json!({"input_tokens":i,"cached_input_tokens":c,"output_tokens":o});
    json!({"timestamp":stamp(ts),"type":"event_msg","payload":{"type":"token_count","info":{
        "total_token_usage":usage(total),"last_token_usage":usage(last)}}})
}

pub(super) fn thread(id: &str, parent: Option<&str>) -> Value {
    json!({"timestamp":stamp(now()),"type":"session_meta","payload":{"id":id,"forked_from_id":parent}})
}

pub(super) fn through_exo(ts: i64, model: &str, usage: [u64; 3]) -> Value {
    let [fresh, cached, output] = usage;
    json!({"ts":ts,"source":"Exo Proxy","provider":"one","model":model,"fresh_input":fresh,
        "cached_input":cached,"output_tokens":output,"ttft_ms":5,"status":200,"cost":9.0})
}

pub(super) const EXO_LOG: &str = "ExoProxy/proxy_events.jsonl";

#[test]
fn a_claude_answer_counts_once_with_its_final_size() {
    run("a_claude_answer_counts_once_with_its_final_size", || {
        let home = home();
        let t = now();
        put(
            &home,
            ".claude/projects/a/one.jsonl",
            &[
                claude("m1", t, [10, 100, 20, 1]),
                claude("m1", t + 9, [10, 100, 20, 50]),
            ],
        );
        // Resuming a chat copies it into a new file.
        put(
            &home,
            ".claude/projects/a/two.jsonl",
            &[
                claude("m1", t, [10, 100, 20, 1]),
                claude("m2", t + 60, [1, 2, 3, 4]),
            ],
        );
        assert_eq!(totals(&all()["summary"]), [2, 34, 102, 54]);
    });
}

#[test]
fn a_forked_codex_chat_does_not_count_its_history_again() {
    run(
        "a_forked_codex_chat_does_not_count_its_history_again",
        || {
            let home = home();
            let t = now();
            let history = [
                codex(t, [100, 40, 10], [100, 40, 10]),
                codex(t + 5, [300, 140, 30], [200, 100, 20]),
            ];
            let mut parent = vec![thread("p", None)];
            parent.extend(history.clone());
            put(&home, ".codex/sessions/2026/a.jsonl", &parent);
            let mut fork = vec![thread("f", Some("p")), thread("p", None)];
            // The copies carry the time of the fork.
            fork.extend([
                codex(t + 900, [100, 40, 10], [100, 40, 10]),
                codex(t + 900, [300, 140, 30], [200, 100, 20]),
            ]);
            fork.push(codex(t + 950, [350, 150, 35], [50, 10, 5]));
            put(&home, ".codex/sessions/2026/b.jsonl", &fork);
            // An unrelated chat may well use the same numbers.
            put(
                &home,
                ".codex/sessions/2026/c.jsonl",
                &[thread("x", None), codex(t, [100, 40, 10], [100, 40, 10])],
            );
            // Archiving moves a file; a leftover is the same chat.
            put(&home, ".codex/archived_sessions/a.jsonl", &parent);
            assert_eq!(totals(&all()["summary"]), [4, 260, 190, 45]);
        },
    );
}

#[test]
fn a_request_through_exo_and_in_the_app_log_counts_once() {
    run(
        "a_request_through_exo_and_in_the_app_log_counts_once",
        || {
            let home = home();
            let t = now();
            put(
                &home,
                EXO_LOG,
                &[
                    through_exo(t, "claude-opus-5-6", [30, 100, 50]),
                    through_exo(t + 1, "claude-opus-5-6", [7, 0, 2]),
                ],
            );
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[
                    // Logged minutes later, once its tools had run.
                    claude("same", t + 300, [10, 100, 20, 50]),
                    // Same output at the same moment, but another request.
                    claude("other", t + 1, [900, 0, 0, 50]),
                    // Two alike, of which Exo saw one.
                    claude("small-1", t + 1, [7, 0, 0, 2]),
                    claude("small-2", t + 2, [7, 0, 0, 2]),
                ],
            );
            let v = all();
            assert_eq!(totals(&v["summary"]), [4, 30 + 900 + 7 + 7, 100, 104]);
            let by_app: Vec<_> = v["sources"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    (
                        s["source"].as_str().unwrap(),
                        s["requests"].as_u64().unwrap(),
                    )
                })
                .collect();
            assert_eq!(by_app, [("Claude", 2), ("Exo Proxy", 2)]);
            let only = ask(UsageQuery {
                range: "all".into(),
                source: "Claude".into(),
                ..Default::default()
            });
            assert_eq!(totals(&only["summary"]), [2, 907, 0, 52]);
        },
    );
}

#[test]
fn lines_exo_wrote_before_it_kept_cached_tokens_still_match() {
    run(
        "lines_exo_wrote_before_it_kept_cached_tokens_still_match",
        || {
            let home = home();
            let t = now();
            put(
                &home,
                EXO_LOG,
                &[through_exo(t, "claude-opus-5-6", [0, 10, 50])],
            );
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("m", t + 2, [10, 100, 20, 50])],
            );
            assert_eq!(all()["summary"]["total_requests"], 1);
        },
    );
}

fn sqlite(home: &Path, file: &str, sql: &str) -> Connection {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(sql).unwrap();
    db
}

fn opencode_chats(home: &Path, ms: i64) {
    let db = sqlite(
        home,
        ".local/share/opencode/opencode.db",
        "CREATE TABLE message(id TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE session_message(id TEXT, type TEXT, time_created INTEGER, data TEXT);",
    );
    let tokens = json!({"input":10,"output":4,"reasoning":1,"cache":{"read":7,"write":3}});
    let old =
        json!({"role":"assistant","modelID":"m","providerID":"p","tokens":tokens}).to_string();
    let new = json!({"model":{"id":"m","providerID":"p"},"tokens":tokens}).to_string();
    let user = json!({"role":"user","tokens":tokens}).to_string();
    db.execute(
        "INSERT INTO message VALUES('both',?1,?2),('user',?1,?3),('broken',?1,'{')",
        (ms, &old, &user),
    )
    .unwrap();
    db.execute("INSERT INTO session_message VALUES('both','assistant',?1,?2),('new','assistant',?1,?2),('u','user',?1,?2)", (ms, &new)).unwrap();
}

fn deepseek_chat(home: &Path, ms: i64) {
    use ruzstd::encoding::{compress_to_vec, CompressionLevel};
    let line = |id: &str| {
        json!({"type":"assistant/message","time":ms,"data":{"message":{"id":id,"source":{"model":"m"}},
        "usage":{"inputTokens":10,"outputTokens":5,"cacheReadTokens":7,"cacheWriteTokens":3}}}).to_string() + "\n"
    };
    let summary =
        json!({"type":"compaction/summary","time":ms,"data":{"compactionId":"c","model":"m",
        "usage":{"inputTokens":13,"outputTokens":5,"cacheReadTokens":7}}})
        .to_string()
            + "\n";
    let block = |text: &str| compress_to_vec(text.as_bytes(), CompressionLevel::Fastest);
    let mut file = [block(&line("a")), block(&summary)].concat();
    let unfinished = block(&line("z"));
    file.extend(&unfinished[..unfinished.len() / 2]);
    for (chat, bytes) in [("one", file), ("fork", block(&line("a")))] {
        let dir = home.join(".dsh/sessions/project").join(chat);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session.v4.jsonl.zstd"), bytes).unwrap();
    }
}

fn pi_chat(id: &str, ts: i64) -> Value {
    json!({"type":"message","id":id,"timestamp":stamp(ts),"message":{"role":"assistant","provider":"p","model":"m",
        "stopReason":"stop","usage":{"input":10,"output":5,"cacheRead":7,"cacheWrite":3}}})
}

fn kimi_chat(ms: i64) -> [Value; 5] {
    let usage = json!({"inputOther":10,"output":5,"inputCacheRead":7,"inputCacheCreation":3});
    let step = |id: &str| json!({"type":"context.append_loop_event","time":ms,"event":{"type":"step.end","messageId":id,"usage":usage}});
    [
        json!({"type":"usage.record","model":"m","usage":usage}),
        step("a"),
        step("b"),
        json!({"type":"agent.message.appended","time":ms,"message":{"message":{"role":"assistant"},"meta":{"messageId":"b","usage":usage}}}),
        json!({"type":"note","time":ms}),
    ]
}

fn grok_use(calls: u64) -> Value {
    json!({"modelUsage":{"m":{"inputTokens":20 * calls,"cachedReadTokens":7 * calls,"outputTokens":5 * calls,"modelCalls":calls}}})
}

#[test]
fn every_app_is_read() {
    run("every_app_is_read", || {
        let home = home();
        let t = now();
        let ms = t * 1000;
        put(
            &home,
            ".gemini/tmp/x/chats/session-1.json",
            &[json!({"messages":[
            {"id":"a","timestamp":stamp(t),"model":"m","tokens":{"input":20,"cached":7,"output":4,"thoughts":1}},
            {"id":"b","timestamp":stamp(t),"model":"m","tokens":{"input":20,"cached":7,"output":5}}]})],
        );
        opencode_chats(&home, ms);
        deepseek_chat(&home, ms);
        put(
            &home,
            ".pi/agent/sessions/x/a.jsonl",
            &[json!({"type":"session"}), pi_chat("a", t), pi_chat("b", t)],
        );
        put(
            &home,
            ".pi/agent/sessions/x/fork.jsonl",
            &[json!({"type":"session"}), pi_chat("a", t)],
        );
        put(
            &home,
            ".omp/agent/sessions/x/a.jsonl",
            &[json!({"type":"title"}), pi_chat("a", t), pi_chat("b", t)],
        );
        put(
            &home,
            ".kimi-code/sessions/w/s/agents/main/wire.jsonl",
            &kimi_chat(ms),
        );
        put(
            &home,
            ".grok/sessions/c/s/updates.jsonl",
            &[
                json!({"timestamp":t,"params":{"update":{"sessionUpdate":"turn_completed","prompt_id":"1","usage":grok_use(1)}}}),
                json!({"timestamp":t,"params":{"update":{"sessionUpdate":"tool","usage":grok_use(1)}}}),
            ],
        );
        let turn = json!({"turnId":"2","endedAt":ms,"modelUsage":grok_use(1)["modelUsage"]});
        for chat in ["one", "fork"] {
            put(
                &home,
                &format!(".grok/agent-host/sessions/{chat}/usage.json"),
                &[json!({"turns":[turn]})],
            );
        }
        let db = sqlite(&home, ".minimax/v2/sqlite/runtime-state.sqlite", "CREATE TABLE local_runtime_token_usage(id INTEGER, ts INTEGER,
            model TEXT, input_tokens INTEGER, output_tokens INTEGER, reasoning_tokens INTEGER, cache_read_tokens INTEGER, cache_write_tokens INTEGER)");
        db.execute("INSERT INTO local_runtime_token_usage VALUES(1,?1,'p/m',10,4,1,7,3),(2,?1,'m',13,5,NULL,7,NULL)", [ms]).unwrap();

        let v = all();
        let apps = v["sources"].as_array().unwrap();
        for app in [
            "Gemini",
            "OpenCode",
            "DeepSeek",
            "Pi",
            "Oh My Pi",
            "Kimi Code",
            "Grok Build",
            "MCode",
        ] {
            let found = apps
                .iter()
                .find(|a| a["source"] == app)
                .unwrap_or_else(|| panic!("{app} is missing"));
            assert_eq!(totals(found), [2, 26, 14, 10], "{app}");
        }
        assert_eq!(apps.len(), 8);
        assert!(
            v["models"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["model"] == "m"),
            "{}",
            v["models"]
        );
    });
}

#[test]
fn a_grok_turn_exo_already_counted_is_left_out() {
    run("a_grok_turn_exo_already_counted_is_left_out", || {
        let home = home();
        let t = now();
        put(
            &home,
            EXO_LOG,
            &[
                through_exo(t, "grok-4", [10, 5, 2]),
                through_exo(t + 20, "grok-4", [10, 5, 3]),
            ],
        );
        let turn = |ts: i64, id: &str, model: &str| {
            json!({"timestamp":ts,"params":{"update":{"sessionUpdate":"turn_completed",
            "prompt_id":id,"usage":{"modelUsage":{model:{"inputTokens":30,"cachedReadTokens":10,"outputTokens":5,"modelCalls":2}}}}}})
        };
        put(
            &home,
            ".grok/sessions/c/s/updates.jsonl",
            &[
                turn(t + 21, "1", "exo/one/grok-4"),
                turn(t + 21, "2", "other"),
            ],
        );
        assert_eq!(totals(&all()["summary"]), [4, 40, 20, 10]);
    });
}

fn cc_switch(t: i64) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE providers(id TEXT, app_type TEXT, name TEXT);
         INSERT INTO providers VALUES('p','claude','My Relay');
         CREATE TABLE proxy_request_logs(request_id TEXT, provider_id TEXT, app_type TEXT, model TEXT, input_tokens INTEGER,
            output_tokens INTEGER, cache_read_tokens INTEGER, cache_creation_tokens INTEGER, input_token_semantics INTEGER,
            first_token_ms INTEGER, status_code INTEGER, created_at INTEGER);
         CREATE TABLE usage_daily_rollups(date TEXT, provider_id TEXT, app_type TEXT, model TEXT, request_count INTEGER,
            success_count INTEGER, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
            cache_creation_tokens INTEGER, input_token_semantics INTEGER);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO proxy_request_logs VALUES
            ('a','p','claude','claude-opus-5-6',10,50,100,20,0,NULL,200,?1),
            ('b','p','claude','claude-opus-5-6',11,51,100,20,2,80,200,?1),
            ('c','q','codex','gpt-6.2-sol',130,5,30,0,1,NULL,500,?1)",
        [t],
    )
    .unwrap();
    db
}

#[test]
fn cc_switch_history_has_the_last_30_days_and_old_totals_once() {
    run(
        "cc_switch_history_has_the_last_30_days_and_old_totals_once",
        || {
            let home = home();
            let t = now();
            let old = Local::now().date_naive() - ChronoDuration::days(45);
            let db = cc_switch(t);
            db.execute(
                "INSERT INTO usage_daily_rollups VALUES
            (?1,'p','claude','claude-opus-5-6',10,9,1000,200,3000,0,2),
            (?1,'p','codex','gpt-6.2-sol',4,4,500,40,100,0,1)",
                [old.to_string()],
            )
            .unwrap();
            // Claude's own logs hold request "a", and two requests of the old day.
            let day = local_start_of_day(old) + 60;
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[
                    claude("a", t, [10, 100, 20, 50]),
                    claude("x", day, [100, 300, 0, 20]),
                    claude("y", day, [100, 300, 0, 20]),
                ],
            );
            assert_eq!(import_cc_history(&db).unwrap(), 17);
            let v = all();
            assert_eq!(
                totals(&v["summary"]),
                [
                    17,
                    30 + 31 + 100 + 1000 + 400,
                    100 + 100 + 30 + 3000 + 100,
                    50 + 51 + 5 + 200 + 40
                ]
            );
            assert_eq!(v["summary"]["failed_requests"], 2);
            assert!(v["filter_options"]["providers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["name"] == "My Relay"));
            assert!(v["logs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["date"] != old.to_string() || l["source"] == "Claude"));
            // Again, and with an empty database.
            import_cc_history(&db).unwrap();
            assert_eq!(
                import_cc_history(&Connection::open_in_memory().unwrap()).unwrap(),
                0
            );
            assert_eq!(all()["summary"], v["summary"]);
            let month = ask(UsageQuery {
                range: "30d".into(),
                ..Default::default()
            });
            assert_eq!(month["summary"]["total_requests"], 3);
            let bars: u64 = month["buckets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["requests"].as_u64().unwrap())
                .sum();
            assert_eq!(bars, 3);
        },
    );
}

#[test]
fn prices_can_be_changed_and_apply_to_everything_counted() {
    run(
        "prices_can_be_changed_and_apply_to_everything_counted",
        || {
            let home = home();
            let million = 1_000_000;
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("m", now(), [million, million, million, million])],
            );
            let mut free = claude("n", now(), [5, 0, 0, 5]);
            free["message"]["model"] = json!("my-own-model");
            put(&home, ".claude/projects/a/two.jsonl", &[free]);
            let v = all();
            // Input 4, cached 0.20, written 5, output 20.
            assert_eq!(
                (
                    v["summary"]["total_cost"].as_f64(),
                    v["summary"]["unpriced_tokens"].as_u64()
                ),
                (Some(29.2), Some(10))
            );

            let price = Price {
                input: 1.0,
                output: 2.0,
                cache_read: 0.5,
                cache_write: 0.0,
            };
            prices::set("exo/one/claude-opus-5-6", Some(price)).unwrap();
            prices::set(
                "my-own-model",
                Some(Price {
                    input: 0.0,
                    output: 0.0,
                    cache_read: 0.0,
                    cache_write: 0.0,
                }),
            )
            .unwrap();
            let v = all();
            assert_eq!(
                (
                    v["summary"]["total_cost"].as_f64(),
                    v["summary"]["unpriced_tokens"].as_u64()
                ),
                (Some(4.5), Some(0))
            );
            assert_eq!(v["models"][0]["own_price"], true);
            assert_eq!(v["models"][0]["price"], json!([1.0, 2.0, 0.5, 0.0]));

            prices::set("Claude-Opus-5.6", None).unwrap();
            assert_eq!(all()["summary"]["total_cost"], 29.2);
            for bad in [-1.0, f64::NAN, f64::INFINITY, 1e9] {
                prices::set(
                    "m",
                    Some(Price {
                        input: bad,
                        ..price
                    }),
                )
                .unwrap_err();
            }
            prices::set("  ", Some(price)).unwrap_err();
            // A damaged file is reported, not replaced.
            let file = data_dir().join("prices.json");
            fs::write(&file, "{ \"m\": [1,").unwrap();
            prices::set("m", Some(price)).unwrap_err();
            assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"m\": [1,");
            assert_eq!(all()["summary"]["total_cost"], 29.2);
        },
    );
}

#[test]
fn a_model_is_priced_by_any_of_its_names() {
    run("a_model_is_priced_by_any_of_its_names", || {
        home();
        let book = Book::open();
        let opus = book.find("claude-opus-5-6").unwrap();
        for same in [
            "Claude-Opus-5.6",
            "exo/one/claude-opus-5-6[1m]",
            "exo-claude/one/anthropic/claude-opus-5.6",
            "anthropic/claude-opus-5-6:thinking",
            "claude-opus-5-6-20261101",
            "claude-opus-5-6-2026-11-01-high",
        ] {
            assert_eq!(book.find(same), Some(opus), "{same}");
        }
        assert_ne!(book.find("claude-opus-5").unwrap(), opus);
        assert_eq!(
            book.find("vendor/some-model-free"),
            Some(([0.0; 4].into(), false))
        );
        for unknown in ["", "claude-opus-99", "gpt", "-high", "é-2026"] {
            assert_eq!(book.find(unknown), None, "{unknown}");
        }
    });
}

#[test]
fn a_locked_or_half_written_log_never_loses_what_was_counted() {
    run(
        "a_locked_or_half_written_log_never_loses_what_was_counted",
        || {
            let home = home();
            opencode_chats(&home, now() * 1000);
            let path = home.join(".local/share/opencode/opencode.db");
            let store = UsageSyncStore::with_all_fixtures();
            assert_eq!(store.sync_if_needed(true).1, 2);
            fs::write(&path, "not a database, for a moment").unwrap();
            assert_eq!(store.sync_if_needed(true).1, 2);
            put(&home, ".pi/agent/sessions/a.jsonl", &[pi_chat("a", now())]);
            let file = home.join(".pi/agent/sessions/a.jsonl");
            let text = fs::read_to_string(&file).unwrap() + "{\"type\":\"mess";
            fs::write(&file, text).unwrap();
            assert_eq!(store.sync_if_needed(true).1, 3);
        },
    );
}

#[test]
fn cached_tokens_are_part_of_the_input_in_every_format() {
    let same = |v: Value| {
        let t: TokenUsage = extract_usage_tokens_full(&json!({ "usage": v }));
        (t.input, t.cached, t.output)
    };
    assert_eq!(
        same(
            json!({"input_tokens":10,"cache_read_input_tokens":100,"cache_creation_input_tokens":20,"output_tokens":5})
        ),
        (130, 100, 5)
    );
    assert_eq!(
        same(
            json!({"input_tokens":130,"input_tokens_details":{"cached_tokens":100},"output_tokens":5})
        ),
        (130, 100, 5)
    );
    assert_eq!(
        same(
            json!({"prompt_tokens":130,"prompt_tokens_details":{"cached_tokens":100},"completion_tokens":5})
        ),
        (130, 100, 5)
    );
}

#[test]
fn independent_requests_survive_equal_outputs_and_copied_proxy_records() {
    run(
        "independent_requests_survive_equal_outputs_and_copied_proxy_records",
        || {
            let home = home();
            let t = now();
            let mut first = through_exo(t, "claude-opus-5-6", [0, 10, 50]);
            first["event_id"] = json!(1);
            let mut other = first.clone();
            other["event_id"] = json!(2);
            put(&home, EXO_LOG, &[first.clone(), other, first]);
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("another", t, [10, 100, 20, 50])],
            );
            assert_eq!(totals(&all()["summary"]), [3, 30, 120, 150]);
        },
    );
}

#[test]
fn unrelated_models_with_identical_token_counts_are_distinct() {
    run(
        "unrelated_models_with_identical_token_counts_are_distinct",
        || {
            let home = home();
            let t = now();
            put(
                &home,
                EXO_LOG,
                &[through_exo(t, "different-model", [30, 100, 50])],
            );
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("same-time", t, [10, 100, 20, 50])],
            );
            assert_eq!(totals(&all()["summary"]), [2, 60, 200, 100]);
        },
    );
}

#[test]
fn scans_only_selected_histories_and_forgets_revoked_indexes() {
    run(
        "scans_only_selected_histories_and_forgets_revoked_indexes",
        || {
            let home = home();
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("a", now(), [21, 0, 0, 3])],
            );
            put(&home, ".pi/agent/sessions/a.jsonl", &[pi_chat("c", now())]);
            put(&home, EXO_LOG, &[through_exo(now(), "my-model", [8, 3, 5])]);
            let store = UsageSyncStore::default();
            assert_eq!(store.sync_if_needed(false).1, 1);
            store.set_sources(&[String::from("claude")].into());
            assert_eq!(store.sync_if_needed(false).1, 2);
            let guard = store.inner.lock().unwrap();
            assert!(!guard
                .file_cache
                .keys()
                .any(|path| path.starts_with(home.join(".pi"))));
            drop(guard);
            store.set_sources(&BTreeSet::new());
            assert_eq!(store.sync_if_needed(false).1, 1);
            assert!(!store
                .inner
                .lock()
                .unwrap()
                .models
                .items
                .iter()
                .any(|model| model.contains("claude")));
        },
    );
}

#[test]
fn usage_log_rotates_both_segments_and_reset_clears_them() {
    run(
        "usage_log_rotates_both_segments_and_reset_clears_them",
        || {
            home();
            let path = proxy_events_log_path();
            let old = path.with_extension("jsonl.old");
            let event = |n| serde_json::to_vec(&through_exo(now(), n, [9, 2, 5])).unwrap();
            let size = event("a").len() as u64 + 1;
            for name in ["a", "b", "c"] {
                append_record(&path, &event(name), size).unwrap();
            }
            assert!(fs::read_to_string(&old)
                .unwrap()
                .contains("\"model\":\"b\""));
            assert!(fs::read_to_string(&path)
                .unwrap()
                .contains("\"model\":\"c\""));
            assert_eq!(UsageSyncStore::default().sync_if_needed(true).1, 2);
            clear_proxy_events_log();
            assert!(!path.exists() && !old.exists());
        },
    );
}
