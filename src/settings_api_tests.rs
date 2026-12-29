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
            let new = json!({"providers": c, "plugins": {"enabled": true, "disabled": ["x"]}, "external_cache_enabled": true,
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
        choose("b");
        let notice = config::settings_notice().expect("the failed save is reported");
        assert!(notice.contains("save"), "{notice}");
        std::fs::remove_dir_all(config::config_path()).unwrap();
        choose("b");
        assert_eq!(config::settings_notice(), None);
    });
}
