//! Importing, exporting and saving settings, through the same handlers the page uses.

use super::*;
use crate::app_settings::tests::{fresh_profile, isolated_at};

fn run(name: &str, body: fn()) {
    isolated_at(&format!("settings_api_tests::{name}"), body);
}

fn exo() -> Arc<AppState> {
    fresh_profile();
    let provider = |url: &str| json!({"name": "One", "base_url": url, "keys": ["fixture-only"], "extra_headers": {"x-team": "mine"}});
    let cfg = serde_json::from_value(json!({
        "initialized": true, "auto_failover": false, "privacy_filter_enabled": true, "default_provider": "a",
        "circuit_failure_threshold": 7, "failover_queue": ["b"],
        "providers": {"a": provider("https://a.example/v1"), "b": provider("https://b.example/v1")}
    }));
    AppState::new(cfg.unwrap())
}

fn wait<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(work)
}

fn import(state: &Arc<AppState>, config: Value, merge: bool) -> Value {
    let req = serde_json::from_value(json!({"config": config, "merge": merge})).unwrap();
    wait(api_import(State(state.clone()), Json(req))).0
}

#[test]
fn importing_a_file_without_keys_keeps_your_keys_and_headers() {
    run(
        "importing_a_file_without_keys_keeps_your_keys_and_headers",
        || {
            for merge in [true, false] {
                let state = exo();
                let shared = wait(api_export(
                    State(state.clone()),
                    Query(ExportQuery::default()),
                ))
                .0["config"]
                    .clone();
                assert!(
                    !shared.to_string().contains("fixture-only")
                        && !shared.to_string().contains("x-team")
                );
                assert_eq!(import(&state, shared.clone(), merge)["imported"], 2);
                let cfg = state.config_snapshot();
                assert_eq!(cfg.providers["a"].keys, ["fixture-only"], "merge {merge}");
                assert_eq!(
                    cfg.providers["a"].extra_headers["x-team"], "mine",
                    "merge {merge}"
                );

                // Never hand the key to a different address.
                let mut moved = shared;
                moved["providers"]["a"]["base_url"] = json!("https://other.example/v1");
                import(&state, moved, merge);
                let cfg = state.config_snapshot();
                assert!(
                    cfg.providers["a"].keys.is_empty()
                        && cfg.providers["a"].extra_headers.is_empty()
                );
            }
        },
    );
}

#[test]
fn importing_changes_only_what_the_file_has() {
    run("importing_changes_only_what_the_file_has", || {
        let state = exo();
        let new = json!({"providers": {"c": {"name": "C", "base_url": "https://c.example/v1"}, "bad": {"name": "Bad", "base_url": ""}}});
        assert_eq!(import(&state, new, true)["imported"], 1);
        let cfg = state.config_snapshot();
        assert_eq!(cfg.providers.len(), 3);
        assert!(!cfg.auto_failover && cfg.privacy_filter_enabled);
        assert_eq!(
            (cfg.circuit_failure_threshold, cfg.default_provider.as_str()),
            (7, "a")
        );
        assert_eq!(cfg.failover_queue, ["b"]);

        import(
            &state,
            json!({"providers": {"c": {"name": "C", "base_url": "https://c.example/v1"}}, "auto_failover": true}),
            false,
        );
        let cfg = state.config_snapshot();
        assert_eq!(
            (
                cfg.providers.len(),
                cfg.default_provider.as_str(),
                cfg.auto_failover
            ),
            (1, "c", true)
        );
        assert!(cfg.failover_queue.is_empty());
    });
}

#[test]
fn importing_an_older_file_keeps_cache_plugin_and_privacy_choices() {
    run(
        "importing_an_older_file_keeps_cache_plugin_and_privacy_choices",
        || {
            let state = exo();
            let c = json!({"c": {"name": "C", "base_url": "https://c.example/v1"}});
            let local=serde_json::from_value(json!({"plugins_enabled":true,"plugins_disabled":["x"],"external_cache_enabled":true})).unwrap();
            assert_eq!(
                wait(api_settings(State(state.clone()), Json(local))).0["ok"],
                true
            );
            let new = json!({"providers": c,
            "external_cache_ttl_seconds": 1, "external_cache_max_entries": 90000, "decacher_mode": "aggressive",
            "privacy_policy": {"email": false}});
            import(&state, new, true);
            import(&state, json!({"providers": c}), true);
            let cfg = state.config_snapshot();
            assert!(cfg.plugins.enabled && cfg.external_cache_enabled && !cfg.privacy_policy.email);
            assert_eq!(
                (
                    cfg.external_cache_ttl_seconds,
                    cfg.external_cache_max_entries
                ),
                (30, 5000)
            );
            assert_eq!(
                (cfg.decacher_mode.as_str(), cfg.plugins.disabled.len()),
                ("aggressive", 1)
            );
        },
    );
}

#[test]
fn a_file_without_providers_is_refused() {
    run("a_file_without_providers_is_refused", || {
        for file in [
            json!({}),
            json!({"name": "some other file"}),
            json!({"providers": {"x": {"name": "X", "base_url": " "}}}),
            json!([1]),
        ] {
            let state = exo();
            for merge in [true, false] {
                let answer = import(&state, file.clone(), merge);
                assert_eq!(answer["ok"], false, "{file}");
                assert!(answer["message"].is_string());
                assert_eq!(state.config_snapshot().providers.len(), 2);
            }
        }
    });
}

#[test]
fn a_failed_save_is_shown_until_saving_works_again() {
    run("a_failed_save_is_shown_until_saving_works_again", || {
        let state = exo();
        let choose = |pid: &str| wait(api_set_default(State(state.clone()), Path(pid.to_string())));
        choose("a");
        assert_eq!(config::settings_notice(), None);
        std::fs::remove_file(config::config_path()).unwrap();
        // A folder in its place can't be written.
        std::fs::create_dir_all(config::config_path().join("inside")).unwrap();
        assert_eq!(choose("b").status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(state.config_snapshot().default_provider, "a");
        let change = serde_json::from_value(json!({"auto_failover":true})).unwrap();
        assert_eq!(
            wait(api_settings(State(state.clone()), Json(change))).0["ok"],
            false
        );
        assert!(!state.config_snapshot().auto_failover);
        assert_eq!(
            import(
                &state,
                json!({"providers":{"c":{"name":"C","base_url":"https://c.example/v1"}}}),
                false
            )["ok"],
            false
        );
        assert!(state.config_snapshot().providers.contains_key("a"));
        let notice = config::settings_notice().expect("the failed save is reported");
        assert!(notice.contains("save"), "{notice}");
        std::fs::remove_dir_all(config::config_path()).unwrap();
        choose("b");
        assert_eq!(config::settings_notice(), None);
    });
}

#[test]
fn backup_preview_excludes_values_is_read_only_and_refuses_a_stale_restore() {
    run(
        "backup_preview_excludes_values_is_read_only_and_refuses_a_stale_restore",
        || {
            let state = exo();
            state.update_config(|cfg| {
                cfg.auto_check.enabled = true;
                cfg.auto_check.providers = vec!["a".into()];
                cfg.dubias.enabled = true;
                cfg.dubias.watch = vec![dubias::Target {
                    pid: "a".into(),
                    model: "m".into(),
                }];
            });
            let file = json!({"providers":{
            "a":{"name":"One","base_url":"https://new.example/v1","keys":["preview-key"]},
            "new":{"name":"New","base_url":"https://two.example/v1"},
            "bad":{"name":"Bad","base_url":""}},
            "privacy_filter_enabled":false,"max_retries":49,"location_lookups":true});
            let run_import = |preview, revision: Value| {
                let req = serde_json::from_value(
                    json!({"config":file, "merge":false,"preview":preview,"revision":revision}),
                )
                .unwrap();
                wait(api_import(State(state.clone()), Json(req))).0
            };
            let res = run_import(true, Value::Null);
            let changes = &res["changes"];
            for key in ["added", "updated", "redirected", "removed"] {
                assert_eq!(changes[key], 1, "{res}");
            }
            assert_eq!(res["skipped"], 1);
            assert!(changes["settings"]
                .as_array()
                .unwrap()
                .contains(&json!("privacy_filter_enabled")));
            assert!(changes["provider_fields"]
                .as_array()
                .unwrap()
                .contains(&json!("base_url")));
            for hidden in [
                "preview-key",
                "fixture-only",
                "x-team",
                "https://",
                "location_lookups",
            ] {
                assert!(!res.to_string().contains(hidden));
            }
            assert!(state.config_snapshot().privacy_filter_enabled);
            assert!(!config::config_path().exists());
            state.update_config(|cfg| cfg.hide_mascot = true);
            assert_eq!(run_import(false, res["revision"].clone())["ok"], false);
            assert!(state.config_snapshot().providers.contains_key("b"));
            let refreshed = run_import(true, Value::Null);
            assert_eq!(run_import(false, refreshed["revision"].clone())["ok"], true);
            let cfg = state.config_snapshot();
            assert!(!cfg.providers.contains_key("b"));
            assert!(!cfg.privacy_filter_enabled && !cfg.location_lookups);
            assert!(cfg.auto_check.providers.is_empty() && !cfg.dubias.enabled);
            assert!(cfg.hide_mascot);
            assert!(
                !serde_json::from_value::<CcSwitchImportDbReq>(json!({}))
                    .unwrap()
                    .import_usage
            );
        },
    );
}

#[test]
fn restoring_a_backup_recovers_routing_and_display_policy() {
    run(
        "restoring_a_backup_recovers_routing_and_display_policy",
        || {
            let state = exo();
            let body = json!({"providers":{"a":{"name":"A","base_url":"https://a.example/v1"}},"max_retries":5,
            "aggregated_models":["exo/a/m","exo/missing/m"],"blocked_models":["paused"],"hide_mascot":true,
            "session_filter_mode":"off","notify_luna":false,"wire_via_proxy":false,"show_balances":false});
            assert_eq!(import(&state, body, false)["imported"], 1);
            let cfg = state.config_snapshot();
            assert_eq!(cfg.max_retries, 5);
            assert_eq!(cfg.aggregated_models, ["exo/a/m"]);
            assert_eq!(cfg.blocked_models, ["paused"]);
            assert_eq!(cfg.session_filter_mode, "off");
            assert!(
                cfg.hide_mascot && !cfg.notify_luna && !cfg.wire_via_proxy && !cfg.show_balances
            );
        },
    );
}

#[test]
fn imports_never_grant_local_permissions_and_report_skipped_providers() {
    run(
        "imports_never_grant_local_permissions_and_report_skipped_providers",
        || {
            let state = exo();
            let settings = json!({"providers":{"c":{"name":"C","base_url":"https://c.example/v1"},"bad":{"name":"Bad","base_url":"http://bad.example/"}},"automatic_catalogs":true,
        "location_lookups":true,"background_updates":true,"show_balances":true,
        "auto_check":{"enabled":true,"providers":["c"]},"history_sources":["codex"],
        "plugins":{"enabled":true},"external_cache_enabled":true,"test_on_wire":true,
        "restart_desktop_after_wiring":true});
            let response = import(&state, settings, true);
            assert_eq!(response["imported"], 1);
            assert_eq!(response["skipped"], 1);
            let cfg = state.config_snapshot();
            assert!(
                !cfg.location_lookups
                    && !cfg.background_updates
                    && !cfg.automatic_catalogs
                    && !cfg.test_on_wire
            );
            assert!(!cfg.show_balances && !cfg.auto_check.enabled && !cfg.restart_codex_on_switch);
            assert!(
                !cfg.plugins.enabled
                    && !cfg.external_cache_enabled
                    && cfg.history_sources.is_empty()
            );
            let result = wait(api_locations(
                State(state.clone()),
                Query(LocationsQuery {
                    all: Some(1),
                    refresh: Some(1),
                }),
            ));
            assert_eq!(result.0["disabled"], true);
            let change = |ids: Value| {
                wait(api_settings(
                    State(state.clone()),
                    Json(serde_json::from_value(json!({"history_sources":ids})).unwrap()),
                ))
                .0
            };
            assert_eq!(change(json!(["codex", "pi"]))["ok"], true);
            assert_eq!(change(json!(["unknown"]))["ok"], false);
            assert_eq!(state.config_snapshot().history_sources.len(), 2);
        },
    );
}
