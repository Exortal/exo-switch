use super::tests::{ask, claude, codex, home, now, put, run, thread, through_exo, EXO_LOG};
use super::*;

fn query(change: impl FnOnce(&mut UsageQuery)) -> UsageQuery {
    let mut q = UsageQuery {
        range: "all".into(),
        ..Default::default()
    };
    change(&mut q);
    q
}

fn names(list: &Value) -> Vec<(String, u64)> {
    let rows = list.as_array().unwrap().iter();
    rows.map(|row| {
        (
            row["name"].as_str().unwrap().to_string(),
            row["requests"].as_u64().unwrap(),
        )
    })
    .collect()
}

fn with_status(mut line: Value, status: u16) -> Value {
    line["status"] = json!(status);
    line
}

#[test]
fn every_request_can_be_reached_page_by_page() {
    run(
        "query_tests::every_request_can_be_reached_page_by_page",
        || {
            let start = now() - 1000;
            let lines: Vec<Value> = (0..607)
                .map(|n| through_exo(start + n, "m", [n as u64 + 1, 0, 1]))
                .collect();
            put(&home(), EXO_LOG, &lines);
            let page = |page, page_size| ask(query(|q| (q.page, q.page_size) = (page, page_size)));

            let mut seen = Vec::new();
            for number in 0..4 {
                let v = page(number, 200);
                assert_eq!(
                    (v["log_total"].as_u64(), v["log_pages"].as_u64()),
                    (Some(607), Some(4))
                );
                seen.extend(
                    v["logs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|l| l["fresh_input"].as_u64().unwrap()),
                );
            }
            assert_eq!(seen, (1..=607).rev().collect::<Vec<u64>>());

            // Past the end is the last page; no size is 50; sizes stay reasonable.
            let v = page(99, 200);
            assert_eq!(
                (v["log_page"].as_u64(), v["logs"].as_array().unwrap().len()),
                (Some(3), 7)
            );
            assert_eq!(page(0, 0)["logs"].as_array().unwrap().len(), 50);
            assert_eq!(page(0, usize::MAX)["logs"].as_array().unwrap().len(), 200);
            assert_eq!(page(usize::MAX, 1)["log_page_size"], 10);
            let none = ask(query(|q| q.model = "missing".into()));
            assert_eq!(
                (
                    none["log_total"].as_u64(),
                    none["log_pages"].as_u64(),
                    none["log_page"].as_u64()
                ),
                (Some(0), Some(1), Some(0))
            );
        },
    );
}

#[test]
fn choices_narrow_from_app_to_provider_to_model() {
    run(
        "query_tests::choices_narrow_from_app_to_provider_to_model",
        || {
            let home = home();
            put(
                &home,
                ".claude/projects/a/one.jsonl",
                &[claude("a", now(), [10, 0, 0, 1])],
            );
            put(
                &home,
                ".codex/sessions/2026/one.jsonl",
                &[thread("t", None), codex(now() - 90, [20, 0, 2], [20, 0, 2])],
            );
            let mut other = through_exo(now() - 200, "second", [5, 0, 5]);
            other["provider"] = json!("two");
            put(
                &home,
                EXO_LOG,
                &[
                    through_exo(now() - 300, "first", [7, 0, 7]),
                    through_exo(now() - 400, "first", [8, 0, 8]),
                    other,
                ],
            );

            let v = ask(query(|q| q.source = "Exo Proxy".into()));
            let options = &v["filter_options"];
            assert_eq!(
                names(&options["sources"]).len(),
                3,
                "every app stays on offer"
            );
            assert_eq!(
                names(&options["providers"]),
                [("one".to_string(), 2), ("two".to_string(), 1)]
            );
            assert_eq!(
                names(&options["models"]),
                [("first".to_string(), 2), ("second".to_string(), 1)]
            );

            let v = ask(query(|q| {
                (q.source, q.provider) = ("Exo Proxy".into(), "two".into())
            }));
            assert_eq!(names(&v["filter_options"]["providers"]).len(), 2);
            assert_eq!(
                names(&v["filter_options"]["models"]),
                [("second".to_string(), 1)]
            );
            assert_eq!(v["summary"]["total_requests"], 1);
        },
    );
}

#[test]
fn requests_can_be_picked_by_status() {
    run("query_tests::requests_can_be_picked_by_status", || {
        let t = now();
        put(
            &home(),
            EXO_LOG,
            &[
                through_exo(t, "m", [1, 0, 1]),
                with_status(through_exo(t - 100, "m", [2, 0, 0]), 429),
                with_status(through_exo(t - 200, "m", [3, 0, 0]), 429),
                with_status(through_exo(t - 300, "m", [4, 0, 0]), 502),
            ],
        );
        let count = |status: &str| {
            let v = ask(query(|q| q.status = status.into()));
            let codes = v["filter_options"]["statuses"].clone();
            (
                v["summary"]["total_requests"].as_u64().unwrap(),
                v["log_total"].as_u64().unwrap(),
                codes,
            )
        };
        let codes =
            json!([{"code":200,"requests":1},{"code":429,"requests":2},{"code":502,"requests":1}]);
        for (status, expected) in [
            ("", 4),
            ("ok", 1),
            ("failed", 3),
            ("429", 2),
            ("502", 1),
            ("404", 0),
        ] {
            assert_eq!(
                count(status),
                (expected, expected, codes.clone()),
                "{status}"
            );
        }
    });
}

#[test]
fn the_parts_of_a_cost_add_up_to_it() {
    run("query_tests::the_parts_of_a_cost_add_up_to_it", || {
        let home = home();
        let million = 1_000_000;
        put(
            &home,
            ".claude/projects/a/one.jsonl",
            &[claude("m", now(), [million, million, million, million])],
        );
        let mut free = claude("n", now() - 60, [5, 0, 0, 5]);
        free["message"]["model"] = json!("no-price");
        put(&home, ".claude/projects/a/two.jsonl", &[free]);
        let logs = ask(query(|_| {}))["logs"].clone();
        // New input 4, written 5, cached 0.20, output 20.
        assert_eq!(logs[0]["cost_parts"], json!([4.0, 5.0, 0.2, 20.0]));
        assert_eq!(
            (logs[0]["cost"].as_f64(), logs[0]["cache_written"].as_u64()),
            (Some(29.2), Some(million))
        );
        assert_eq!(
            (&logs[1]["cost_parts"], logs[1]["cost"].as_f64()),
            (&Value::Null, Some(0.0))
        );
    });
}

#[test]
fn the_spreadsheet_has_what_the_page_shows() {
    run(
        "query_tests::the_spreadsheet_has_what_the_page_shows",
        || {
            let home = home();
            let mut odd = through_exo(now() - 100, "=cmd|' /C calc'!A0", [5, 6, 7]);
            odd["provider"] = json!("a \"b\", c\nd");
            put(
                &home,
                EXO_LOG,
                &[
                    through_exo(now(), "gpt-5", [1, 2, 3]),
                    with_status(odd, 500),
                ],
            );
            let csv = |q: &UsageQuery| UsageSyncStore::with_all_fixtures().export_csv(q);

            let text = csv(&query(|_| {}));
            let text = text
                .strip_prefix('\u{feff}')
                .expect("Excel needs the mark to read UTF-8");
            assert!(text.starts_with("Date,Time,App,Provider,Model,Status,Requests,Failed,New input,Written to cache,Cached input,Output,Total tokens,First token (ms),Estimated cost (USD)\r\n"));
            assert!(
                text.contains(",Exo Proxy,one,gpt-5,200,1,0,1,0,2,3,6,5,"),
                "{text}"
            );
            // Quoted, never run as a formula, and no made-up price.
            assert!(
                text.contains(
                    ",\"a \"\"b\"\", c\nd\",'=cmd|' /C calc'!A0,500,1,1,5,0,6,7,18,5,\r\n"
                ),
                "{text}"
            );

            let failed = csv(&query(|q| (q.status, q.page) = ("failed".into(), 7)));
            assert!(failed.contains("calc") && !failed.contains("gpt-5"));
        },
    );
}
