//! Connects every app for real, but in a throwaway profile in a child process,
//! so no test can reach this PC's own settings.

use super::api::{remove_exo, status, undo_last};
use super::merge::{check, parse_json, parse_toml, rewind as rewind_text, Format};
use super::models::{models as app_models, set, MAX_MODELS};
use super::*;
use crate::config::ProxyConfig;
use crate::wiring;
use serde_json::json;
use std::collections::BTreeMap;

const OVERRIDES: &[&str] = &[
    "HERMES_HOME",
    "PI_CODING_AGENT_DIR",
    "PI_CONFIG_DIR",
    "COPILOT_CONFIG_DIR",
    "COPILOT_PROVIDERS_CONFIG",
    "QODER_CONFIG_DIR",
    "QODERCN_CONFIG_DIR",
    "DSH_HOME",
    "XDG_CONFIG_HOME",
    "CODEX_CLI_PATH",
    "CLAUDE_CONFIG_DIR",
    "KIMI_CODE_HOME",
    "GROK_HOME",
    "PI_CODING_AGENT_SESSION_DIR",
    "XDG_DATA_HOME",
];

/// Reruns the named test in a child with its own home folder.
pub(super) fn isolated(name: &str, body: fn()) {
    isolated_at(&format!("app_settings::{name}"), body);
}

pub(crate) fn isolated_at(test: &str, body: fn()) {
    if std::env::var_os("EXO_APP_SETTINGS_CHILD").is_some() {
        return body();
    }
    let home = std::env::temp_dir().join(format!("exo-apps-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&home).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        // The parent already selected the test. An ignored fixture explicitly
        // requested by the operator must actually run in this child as well.
        .args(["--exact", test, "--nocapture", "--include-ignored"])
        .env("EXO_APP_SETTINGS_CHILD", &home)
        .env("PATH", &home);
    for var in OVERRIDES {
        child.env_remove(var);
    }
    use_profile_for(&mut child, &home);
    let out = child.output().unwrap();
    let _ = fs::remove_dir_all(&home);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn use_profile_for(child: &mut std::process::Command, home: &Path) {
    child
        .env("EXO_TEST_PROFILE", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("LOCALAPPDATA", home.join("local"));
}

/// Gives the next check an empty home folder. Only for the child, which runs one test.
pub(crate) fn fresh_profile() -> PathBuf {
    let root = PathBuf::from(std::env::var_os("EXO_APP_SETTINGS_CHILD").unwrap());
    let home = root.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&home).unwrap();
    std::env::set_var("EXO_TEST_PROFILE", &home);
    std::env::set_var("CODEX_HOME", home.join(".codex"));
    std::env::set_var("LOCALAPPDATA", home.join("local"));
    std::env::remove_var("T3CODE_HOME");
    for name in [
        "OPENAI_BASE_URL",
        "OPENAI_API_KEY",
        "OPENAI_MODEL",
        "EXO_PROXY_KEY",
    ] {
        delete_user_env_var(name);
    }
    reload();
    home
}

fn is_exo_file(place: &Place) -> bool {
    place.at.starts_with(data_dir())
}

/// Settings a user could have had before Exo, for every file Exo touches.
fn own_settings(place: &Place) -> &'static str {
    match (place.at.file_name().unwrap().to_str().unwrap(), place.format) {
        ("_meta.json", _) => "{\"appliedId\":\"mine\",\"entries\":[{\"id\":\"mine\",\"name\":\"Mine\"}]}",
        (_, Format::Json) => "{\n    \"zeta\": 1,\n    \"theme\": \"dark\",\n    \"env\": { \"KEEP\": \"yes\" },\n    \"providers\": {}\n}\n",
        (_, Format::Toml) => "# my notes\r\napproval_policy = \"never\" # strict\r\n\r\n[projects.\"C:\\\\work\"]\r\ntrust_level = \"trusted\"\r\n",
        ("cordis.patch.yml", _) => "# mine\n- id: my-plugin\n  config:\n    a: 1\n",
        (_, Format::Yaml) => "# mine\nui:\n  theme: dark\ncustom_providers:\n  - name: mine\n    base_url: \"https://example.test\"\nproviders:\n  mine:\n    baseUrl: https://example.test\n",
        (_, Format::Lines) => "# mine\nMY_VALUE=1\nGEMINI_MODEL=my-model\n",
        ("OPENAI_MODEL", Format::Var) => "my-model",
        (_, Format::Var) => "my-own-value",
        (_, Format::Text) => "my own words\n",
    }
}

fn seed(app: &str) {
    for place in places(app) {
        if is_exo_file(&place)
            || place.name().contains(config::EXO_CLAUDE_DESKTOP_PROFILE_ID)
            || place.name().contains("exo_model_catalog")
        {
            continue;
        }
        place.write(Some(own_settings(&place))).unwrap();
    }
}

fn contents(app: &str) -> BTreeMap<String, Option<String>> {
    places(app)
        .iter()
        .map(|p| (p.name().into_owned(), p.read().unwrap()))
        .collect()
}

/// Every file in the profile except Exo's own, so a place missing from `places` shows up.
fn files(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().unwrap() != "ExoProxy" {
                files(&path, out);
            }
        } else {
            out.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
}

fn everything(home: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    files(home, &mut out);
    for name in ["OPENAI_BASE_URL", "OPENAI_API_KEY", "OPENAI_MODEL"] {
        out.insert(name.into(), get_user_env_var(name).into_bytes());
    }
    out
}

fn test_config() -> ProxyConfig {
    let provider = |name: &str| {
        json!({ "name": name, "base_url": format!("https://{name}.example.test/v1"),
            "keys": [format!("synthetic-{name}")], "default_model": format!("{name}-model") })
    };
    serde_json::from_value(json!({
        "default_provider": "one",
        "providers": { "one": provider("one"), "two": provider("two"), "three": provider("three") }
    }))
    .unwrap()
}

fn connect_unsafely(app: &str, pid: &str, model: &str) -> Result<String, String> {
    let models = [model.to_string(), "gpt-5.5".to_string()];
    models::wire(app, &test_config(), Some(pid), Some(model), &models)
}

fn connect(app: &str, pid: &str, model: &str) -> Result<String, String> {
    apply(app, || connect_unsafely(app, pid, model))
}

fn is_connected(app: &str) -> bool {
    status().iter().find(|s| s["id"] == app).unwrap()["connected"] == true
}

fn assert_readable(app: &str) {
    for place in places(app) {
        if let Some(text) = place.read().unwrap() {
            check(place.format, &text).unwrap_or_else(|e| panic!("{app} {}: {e}", place.name()));
        }
    }
}

#[test]
fn undo_steps_back_exactly_in_every_app() {
    isolated("tests::undo_steps_back_exactly_in_every_app", || {
        for (app, _) in APPS {
            for seeded in [true, false] {
                let home = fresh_profile();
                if seeded {
                    seed(app);
                }
                let start = everything(&home);
                connect(app, "one", "gpt-5").unwrap();
                assert!(is_connected(app), "{app}");
                assert_readable(app);
                let first = everything(&home);
                assert_ne!(start, first, "{app}");
                connect(app, "two", "gpt-5.1").unwrap();
                assert_ne!(first, everything(&home), "{app}");

                undo_last(app).unwrap();
                assert_eq!(first, everything(&home), "{app}, first undo");
                undo_last(app).unwrap();
                assert_eq!(start, everything(&home), "{app}, second undo");
                assert!(undo_last(app).unwrap_err().contains("nothing to undo"));
            }
        }
    });
}

#[test]
fn remove_goes_back_to_the_start_in_every_app() {
    isolated("tests::remove_goes_back_to_the_start_in_every_app", || {
        for (app, _) in APPS {
            for seeded in [true, false] {
                let home = fresh_profile();
                if seeded {
                    seed(app);
                }
                let start = everything(&home);
                // More changes than Exo keeps steps for.
                for n in 0..MAX_STEPS + 3 {
                    connect(app, ["one", "two"][n % 2], &format!("gpt-5.{n}")).unwrap();
                }
                assert_eq!(history(app).unwrap().len(), MAX_STEPS, "{app}");
                remove_exo(app).unwrap();
                assert_eq!(start, everything(&home), "{app}");
                assert!(history(app).unwrap().is_empty());
                assert!(
                    remove_exo(app).unwrap().contains("wasn't using Exo"),
                    "{app}"
                );
            }
        }
    });
}

/// Something the user adds by hand while the app is connected.
fn edit_by_hand(place: &Place) {
    if is_exo_file(place) {
        return;
    }
    let Some(text) = place.read().unwrap() else {
        return;
    };
    let edited = match place.format {
        Format::Json => {
            let mut doc = parse_json(&text).unwrap();
            doc.insert("addedByHand".into(), json!({ "x": [1, 2] }));
            merge::write_json(&doc)
        }
        Format::Toml => format!("{text}\n[added_by_hand]\nx = 1 # note\n"),
        Format::Yaml if text.contains("\n- id:") => format!("{text}- id: added-by-hand\n  x: 1\n"),
        Format::Yaml => format!("{text}added_by_hand:\n  x: 1\n"),
        Format::Lines => format!("{text}ADDED_BY_HAND=1\n"),
        Format::Var | Format::Text => return,
    };
    place.write(Some(&edited)).unwrap();
}

#[test]
fn edits_made_by_hand_survive_undo_and_remove() {
    isolated("tests::edits_made_by_hand_survive_undo_and_remove", || {
        for (app, _) in APPS {
            for undo_only in [true, false] {
                fresh_profile();
                seed(app);
                connect(app, "one", "gpt-5").unwrap();
                places(app).iter().for_each(edit_by_hand);
                if undo_only {
                    undo_last(app).unwrap();
                } else {
                    connect(app, "two", "gpt-5.1").unwrap();
                    remove_exo(app).unwrap();
                }
                assert!(!is_connected(app), "{app}: {:?}", contents(app));
                assert_readable(app);
                for place in places(app).into_iter().filter(|p| !is_exo_file(p)) {
                    let Some(text) = place.read().unwrap() else {
                        continue;
                    };
                    let hand = [
                        "addedByHand",
                        "added_by_hand",
                        "added-by-hand",
                        "ADDED_BY_HAND",
                    ];
                    assert!(
                        place.format == Format::Var || hand.iter().any(|h| text.contains(h)),
                        "{app} lost the edit in {}:\n{text}",
                        place.name()
                    );
                    let own = [
                        "\"theme\": \"dark\"",
                        "\"mine\"",
                        "# my notes",
                        "# mine",
                        "my-",
                    ];
                    assert!(
                        own.iter().any(|o| text.contains(o)) || place.name().contains("e80501"),
                        "{app} lost its own settings in {}:\n{text}",
                        place.name()
                    );
                }
            }
        }
    });
}

#[test]
fn apps_connected_before_there_was_a_history_can_be_removed() {
    isolated(
        "tests::apps_connected_before_there_was_a_history_can_be_removed",
        || {
            for (app, _) in APPS {
                for seeded in [true, false] {
                    fresh_profile();
                    if seeded {
                        seed(app);
                    }
                    let start = contents(app);
                    connect_unsafely(app, "one", "gpt-5").unwrap();
                    assert!(is_connected(app), "{app}");
                    remove_exo(app).unwrap();
                    assert!(!is_connected(app), "{app}: {:?}", contents(app));
                    assert_readable(app);
                    for (name, text) in contents(app) {
                        let text = text.unwrap_or_default();
                        assert!(
                            !text.contains("gpt-5"),
                            "{app} kept a model in {name}:\n{text}"
                        );
                        let had_own =
                            |o: &str| start[&name].as_deref().is_some_and(|s| s.contains(o));
                        for own in [
                            "\"KEEP\"",
                            "\"zeta\"",
                            "# my notes",
                            "# mine",
                            "https://example.test",
                        ] {
                            assert!(
                                !had_own(own) || text.contains(own),
                                "{app} lost {own}:\n{text}"
                            );
                        }
                    }
                }
            }
        },
    );
}

#[test]
fn a_file_exo_cannot_read_is_never_overwritten() {
    isolated("tests::a_file_exo_cannot_read_is_never_overwritten", || {
        for (app, _) in APPS {
            fresh_profile();
            for index in 0..places(app).len() {
                let bad: &[&[u8]] = match places(app)[index].format {
                    Format::Json => &[b"{\n // a comment\n \"a\": 1 }", b"[1]", b"\xff\xfe"],
                    Format::Toml => &[b"a = 1\nb = = 2\n", b"\xff\xfe"],
                    Format::Yaml | Format::Lines => &[b"\xff\xfe"],
                    Format::Var | Format::Text => continue,
                };
                for bytes in bad {
                    let home = fresh_profile();
                    let at = places(app)[index].at.clone();
                    fs::create_dir_all(at.parent().unwrap()).unwrap();
                    fs::write(&at, bytes).unwrap();
                    let start = everything(&home);
                    let error = connect(app, "one", "gpt-5").unwrap_err();
                    assert!(error.starts_with("Nothing was changed."), "{app}: {error}");
                    assert_eq!(start, everything(&home), "{app}");
                    assert!(history(app).unwrap().is_empty());
                }
            }
        }
    });
}

#[test]
fn a_change_that_fails_halfway_is_put_back() {
    isolated("tests::a_change_that_fails_halfway_is_put_back", || {
        for (app, _) in APPS {
            let home = fresh_profile();
            seed(app);
            let start = everything(&home);
            let error = apply(app, || {
                connect_unsafely(app, "one", "gpt-5")?;
                Err("disk full".to_string())
            });
            assert_eq!(error.unwrap_err(), "disk full");
            assert_eq!(start, everything(&home), "{app}");
            assert!(history(app).unwrap().is_empty());
        }

        // The second file can't be written: its folder is a file.
        let home = fresh_profile();
        fs::write(home.join("a.json"), "old").unwrap();
        fs::write(home.join("blocked"), "").unwrap();
        let edit = |at: PathBuf, before: Option<&str>| Edit {
            place: Place {
                at,
                format: Format::Json,
            },
            before: before.map(str::to_owned),
            after: Some("new".into()),
        };
        let edits = [
            edit(home.join("a.json"), Some("old")),
            edit(home.join("blocked").join("b.json"), None),
        ];
        assert!(write_all(&edits).is_err());
        assert_eq!(fs::read_to_string(home.join("a.json")).unwrap(), "old");
    });
}

#[test]
fn undo_stops_when_it_cannot_be_done_safely() {
    isolated("tests::undo_stops_when_it_cannot_be_done_safely", || {
        let home = fresh_profile();
        seed("pi");
        connect("pi", "one", "gpt-5").unwrap();
        fs::write(h::pi_agent_dir().join("settings.json"), "{ broken").unwrap();
        let start = everything(&home);
        assert!(undo_last("pi")
            .unwrap_err()
            .starts_with("Nothing was changed."));
        assert!(remove_exo("pi")
            .unwrap_err()
            .starts_with("Nothing was changed."));
        assert_eq!(start, everything(&home));
        assert_eq!(
            history("pi").unwrap().len(),
            1,
            "the undo step must survive"
        );

        assert!(apply("nope", || Ok(String::new()))
            .unwrap_err()
            .contains("Unknown app"));
        assert!(undo_last("../codex").unwrap_err().contains("Unknown app"));
        assert!(remove_exo("nope").is_err());

        fs::remove_file(h::pi_agent_dir().join("settings.json")).unwrap();
        fs::write(history_dir("pi").join("00000001.json"), "junk").unwrap();
        assert!(connect("pi", "two", "gpt-5")
            .unwrap_err()
            .contains("undo file"));
        assert!(status()
            .iter()
            .any(|s| s["id"] == "pi" && s["problem"].is_string()));
    });
}

#[test]
fn restoring_the_codex_backup_works_on_a_broken_file_and_can_be_undone() {
    isolated(
        "tests::restoring_the_codex_backup_works_on_a_broken_file_and_can_be_undone",
        || {
            fresh_profile();
            seed("codex");
            let original = fs::read(codex_config_path()).unwrap();
            connect("codex", "one", "gpt-5").unwrap();
            fs::write(codex_config_path(), "broken = = 1").unwrap();
            replace("codex", wiring::restore_codex_backup).unwrap();
            assert_eq!(fs::read(codex_config_path()).unwrap(), original);
            undo_last("codex").unwrap();
            assert_eq!(fs::read(codex_config_path()).unwrap(), b"broken = = 1");
        },
    );
}

#[test]
fn rewinding_json_only_touches_what_exo_wrote() {
    let before = r#"{"model":"mine","list":[{"id":"a"}],"gone":1,"env":{"A":"1"}}"#;
    let after = r#"{"model":"exo","list":[{"id":"a"},{"id":"exo"}],"env":{"A":"1","B":"exo"},"new":{"k":"exo"}}"#;
    let now = r#"{"model":"picked later","list":[{"id":"b"},{"id":"a"},{"id":"exo"}],"env":{"A":"2","B":"exo"},"new":{"k":"exo","mine":true}}"#;
    let back = rewind_text(Format::Json, Some(now), Some(after), Some(before))
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::Value::Object(parse_json(&back).unwrap()),
        json!({"model":"picked later","list":[{"id":"b"},{"id":"a"}],"env":{"A":"2"},"new":{"mine":true},"gone":1})
    );
}

#[test]
fn rewinding_toml_keeps_comments_and_later_sections() {
    let before = "model = \"mine\" # fast\n\n[a]\nx = 1\n";
    let after = "model = \"exo\"\n\n[a]\nx = 1\n\n[p.exo]\nurl = \"u\"\n";
    let now = "# top\nmodel = \"exo\"\n\n[a]\nx = 2 # changed\n\n[p.exo]\nurl = \"u\"\n\n[p.mine]\nurl = \"m\"\n";
    let back = rewind_text(Format::Toml, Some(now), Some(after), Some(before))
        .unwrap()
        .unwrap();
    assert!(
        back.contains("x = 2 # changed") && back.contains("[p.mine]"),
        "{back}"
    );
    assert!(
        back.contains("model = \"mine\"") && !back.contains("exo"),
        "{back}"
    );
    parse_toml(&back).unwrap();
}

#[test]
fn rewinding_yaml_refuses_when_the_same_lines_changed() {
    let (before, after) = ("a: 1\nm:\n  x: mine\n", "a: 1\nm:\n  x: exo\n");
    let now = "a: 2\nm:\n  x: exo\nb: 3\n";
    let back = rewind_text(Format::Yaml, Some(now), Some(after), Some(before)).unwrap();
    assert_eq!(back.unwrap(), "a: 2\nm:\n  x: mine\nb: 3\n");
    let clash = "a: 1\nm:\n  x: other\n";
    assert!(rewind_text(Format::Yaml, Some(clash), Some(after), Some(before)).is_err());
}

#[test]
fn rewinding_twice_changes_nothing_more() {
    for (format, before, after) in [
        (Format::Json, "{\"a\":1}", "{\"a\":2}"),
        (Format::Toml, "a = 1\n", "a = 2\n"),
        (Format::Yaml, "a: 1\n", "a: 2\n"),
        (Format::Lines, "A=1\n", "A=2\n"),
        (Format::Var, "1", "2"),
    ] {
        let once = rewind_text(format, Some(after), Some(after), Some(before)).unwrap();
        assert_eq!(once.as_deref(), Some(before));
        let twice = rewind_text(format, once.as_deref(), Some(after), Some(before)).unwrap();
        assert_eq!(twice, once);
    }
}

#[test]
fn the_dashboard_can_connect_undo_and_remove() {
    isolated("tests::the_dashboard_can_connect_undo_and_remove", || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(drive_the_dashboard_api());
    });
}

async fn drive_the_dashboard_api() {
    use axum::routing::{get, post};
    fresh_profile();
    seed("codex");
    seed("opencode");
    let (codex, opencode) = (contents("codex"), contents("opencode"));
    let router = axum::Router::new()
        .route("/list", get(list))
        .route("/:app/undo", post(undo))
        .route("/:app/remove", post(remove))
        .route("/codex", post(crate::api_wire_codex))
        .route("/opencode", post(crate::api_wire_opencode))
        .with_state(crate::proxy::AppState::new(test_config()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |path: &str| {
        let body = json!({ "provider_id": "one", "model": "gpt-5", "skip_test": true,
            "restart_app": false, "via_proxy": true });
        let request = http.post(format!("{base}/{path}")).json(&body);
        async move {
            let answer = request.send().await.unwrap();
            let ok = answer.status().is_success();
            let body: serde_json::Value = answer.json().await.unwrap();
            assert_eq!(body["ok"], ok, "{body}");
            (ok, body["message"].as_str().unwrap().to_string())
        }
    };
    assert!(send("codex").await.0);
    assert!(send("opencode").await.0);
    let listed: serde_json::Value = http
        .get(format!("{base}/list"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let apps = listed["apps"].as_array().unwrap();
    assert_eq!(apps.len(), APPS.len());
    let connected: Vec<_> = apps.iter().filter(|a| a["connected"] == true).collect();
    assert_eq!(connected.len(), 2, "{connected:?}");
    assert!(connected
        .iter()
        .all(|a| a["steps"] == 1 && a["last"]["what"].is_string()));

    assert!(send("codex/undo").await.0);
    assert!(!send("codex/undo").await.0);
    assert!(send("opencode/remove").await.0);
    assert!(!send("nope/remove").await.0);
    assert_eq!(codex, contents("codex"));
    assert_eq!(opencode, contents("opencode"));

    fs::write(opencode_config_path(), "{ // note\n}").unwrap();
    let (ok, message) = send("opencode").await;
    assert!(!ok && message.contains("Nothing was changed"), "{message}");
}

/// b3 code can have several data folders. Each keeps what the user set for its provider.
#[test]
fn b3_code_connects_in_every_data_folder() {
    isolated("tests::b3_code_connects_in_every_data_folder", || {
        let home = fresh_profile();
        for dir in [
            ".t3",
            "local/b3-code-dev",
            "local/b3-code-empty",
            "local/other",
        ] {
            let has_data = dir != "local/b3-code-empty";
            fs::create_dir_all(
                home.join(dir)
                    .join(if has_data { "userdata" } else { "logs" }),
            )
            .unwrap();
        }
        let main = home.join(".t3/userdata/settings.json");
        let second = home.join("local/b3-code-dev/userdata/settings.json");
        let mine = json!({ "idleCompaction": "off", "providerInstances": {
            "codex": { "driver": "codex", "enabled": true },
            "exo": { "driver": "exo", "displayName": "Mine", "enabled": false,
                "config": { "baseUrl": "https://far.example/v1", "apiKey": "synthetic", "customModels": ["a"] } } } });
        fs::write(&main, mine.to_string()).unwrap();
        connect("b3code", "one", "gpt-5").unwrap();

        let read = |path: &Path| {
            serde_json::from_str::<serde_json::Value>(&fs::read_to_string(path).unwrap()).unwrap()
        };
        let address = format!("{}/p/one/b3code/v1", config::base_local_url());
        let saved = read(&main);
        assert_eq!(saved["idleCompaction"], "off");
        assert_eq!(
            saved["providerInstances"]["codex"],
            mine["providerInstances"]["codex"]
        );
        assert_eq!(
            saved["providerInstances"]["exo"],
            json!({ "driver": "exo", "displayName": "Mine", "enabled": true,
            "config": { "baseUrl": address, "customModels": ["a"] } })
        );
        assert_eq!(
            read(&second)["providerInstances"]["exo"]["config"]["baseUrl"],
            address.as_str()
        );
        assert!(
            !home.join("local/b3-code-empty/userdata").exists()
                && !home.join("local/other/userdata/settings.json").exists()
        );
        let route = || {
            crate::harnesses::extra_harness_routes()
                .into_iter()
                .find(|r| r.0 == "b3code")
                .unwrap()
                .2
        };
        assert_eq!(route().as_deref(), Some("one"));

        // Without its history Exo still finds its own entry, and only that one.
        fs::remove_dir_all(history_dir("b3code")).unwrap();
        remove_exo("b3code").unwrap();
        assert_eq!(
            read(&main),
            json!({ "idleCompaction": "off", "providerInstances": { "codex": { "driver": "codex", "enabled": true } } })
        );
        assert_eq!((read(&second), route()), (json!({}), None));

        let odd = "{ \"providerInstances\": [1] }";
        fs::write(&main, odd).unwrap();
        assert!(connect("b3code", "one", "gpt-5")
            .unwrap_err()
            .contains("isn't an object"));
        assert_eq!(fs::read_to_string(&main).unwrap(), odd);
    });
}

/// ZCode refuses its whole file when one entry has a name it doesn't know.
#[test]
fn zcode_gets_an_entry_it_accepts_and_an_old_one_is_repaired() {
    isolated(
        "tests::zcode_gets_an_entry_it_accepts_and_an_old_one_is_repaired",
        || {
            fresh_profile();
            let path = crate::harnesses::zcode_provider_config_path();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mine = json!({ "providerId": "Mine", "enabled": true, "config": { "group": "standard-personal",
            "access": { "type": "api-key", "apiKey": "synthetic" }, "api": { "type": "anthropic-messages", "baseUrl": "https://mine.example/v1" } } });
            // What Exo 2.0.4 and older wrote.
            let old = json!({ "providerId": "exoproxy", "providerName": "Old (Exo)", "enabled": true, "config": { "group": "standard-personal",
            "access": { "apiKey": "exo-local-key" }, "api": { "type": "openai", "baseUrl": "http://127.0.0.1:1/p/x/v1" } } });
            let rules = json!({ "providerModelRules": [{ "providerId": "Mine", "modelId": "a", "config": { "enabled": true } }], "manualProviderModelRules": [] });
            let file = json!({ "schemaVersion": 1, "config": { "providerConfigRules": { "providerRules": [mine, old] }, "modelConfigRules": rules } });
            fs::write(&path, file.to_string()).unwrap();

            let models = ids(&["exo/one/deepseek-v4", "exo/two/org/model:free"]);
            set("zcode", &test_config(), &models, false).unwrap();
            let saved: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            let providers = saved["config"]["providerConfigRules"]["providerRules"]
                .as_array()
                .unwrap();
            assert_eq!(
                (
                    providers.len(),
                    &providers[0],
                    &saved["config"]["modelConfigRules"]
                ),
                (2, &mine, &rules)
            );
            let address = format!("{}/p/one/v1", config::base_local_url());
            assert_eq!(
                providers[1]["config"],
                json!({ "group": "standard-personal",
            "access": { "type": "api-key", "apiKey": "exo-local-key" },
            "api": { "type": "openai-chat-completions", "baseUrl": address },
            "personalModelIds": models, "modelOrder": models })
            );
            let known = [
                "providerId",
                "templateId",
                "providerName",
                "enabled",
                "config",
            ];
            assert!(providers[1]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| known.contains(&k.as_str())));

            // After ZCode's data moved, only the file in the new folder counts.
            let before = fs::read(&path).unwrap();
            let setting = path.with_file_name("setting.json");
            let data = config::home_dir().join("elsewhere");
            fs::write(&setting, json!({ "dataBaseDir": data }).to_string()).unwrap();
            let moved = crate::harnesses::zcode_provider_config_path();
            assert_eq!(moved, data.join(".zcode/v2/provider_config.json"));
            assert!(!is_connected("zcode"));
            set("zcode", &test_config(), &models, false).unwrap();
            assert!(
                fs::read_to_string(&moved)
                    .unwrap()
                    .contains("openai-chat-completions")
                    && is_connected("zcode")
            );
            assert_eq!(fs::read(&path).unwrap(), before);
            for odd in [
                "{}",
                "{\"dataBaseDir\": 5}",
                "{\"dataBaseDir\": \" \"}",
                "broken",
            ] {
                fs::write(&setting, odd).unwrap();
                assert_eq!(
                    crate::harnesses::zcode_provider_config_path(),
                    path,
                    "{odd}"
                );
            }
        },
    );
}

/// OpenCode Desktop reads `providers`, the older command line reads `provider`.
#[test]
fn both_opencode_layouts_connect_and_go_back() {
    isolated("tests::both_opencode_layouts_connect_and_go_back", || {
        let mine = json!({ "package": "x", "name": "Mine" });
        for (before, sections) in [
            (
                json!({ "providers": { "mine": mine }, "model": "mine/a" }),
                &["providers"][..],
            ),
            (
                json!({ "provider": { "mine": mine }, "theme": "dark" }),
                &["provider", "providers"],
            ),
            (json!({}), &["provider", "providers"]),
        ] {
            fresh_profile();
            let path = opencode_config_path();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, serde_json::to_string_pretty(&before).unwrap()).unwrap();
            let read = || {
                serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap())
                    .unwrap()
            };
            let connect = || {
                replace("opencode", || {
                    wiring::wire_opencode(&test_config(), Some("one"), Some("gpt-5"), &[])
                })
                .unwrap()
            };
            connect();
            let connected = read();
            for section in ["provider", "providers"] {
                let here = connected[section].get("exoproxy").is_some();
                assert_eq!(here, sections.contains(&section), "{section}: {connected}");
            }
            undo_last("opencode").unwrap();
            assert_eq!(read(), before);
            connect();
            remove_exo("opencode").unwrap();
            assert_eq!(read(), before);
        }
    });
}

/// Settings the user gave a model stay when the same provider is connected again.
#[test]
fn opencode_keeps_model_settings_for_the_same_provider() {
    isolated(
        "tests::opencode_keeps_model_settings_for_the_same_provider",
        || {
            fresh_profile();
            let path = opencode_config_path();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let read = || {
                serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap())
                    .unwrap()
            };
            let connect = |pid: &str, models: &[&str]| {
                apply("opencode", || {
                    wiring::wire_opencode(&test_config(), Some(pid), Some(models[0]), &ids(models))
                })
                .unwrap()
            };
            let own = json!({ "name": "My model", "limit": { "context": 1050000 },
            "capabilities": { "reasoning": { "effort": ["low", "xhigh", "max"] } } });
            let layouts = [
                (
                    "providers",
                    "settings",
                    "package",
                    "@opencode/ai/providers/openai/responses",
                ),
                ("provider", "options", "npm", "@ai-sdk/openai"),
            ];
            // Another port than now: Exo may get a new one, and it's still the same provider.
            let mut before = json!({});
            for (section, settings, key, package) in layouts {
                before[section] = json!({ "exoproxy": { key: package,
                settings: { "baseURL": "http://127.0.0.1:1/p/one/v1/", "timeout": 5 },
                "models": { "gpt-a": own, "gone": own, "odd": 5 } } });
            }
            fs::write(&path, before.to_string()).unwrap();
            connect("one", &["gpt-a", "gpt-new", "odd"]);
            let saved = read();
            for (section, settings, key, package) in layouts {
                let exo = &saved[section]["exoproxy"];
                assert_eq!(exo[key], package, "{section}");
                assert_eq!(exo["models"]["gpt-a"], own);
                assert_eq!(exo["models"].as_object().unwrap().len(), 3, "{exo}");
                for new in ["gpt-new", "odd"] {
                    assert_eq!(exo["models"][new]["name"], new);
                    assert!(exo["models"][new]
                        .get(if section == "providers" {
                            "capabilities"
                        } else {
                            "variants"
                        })
                        .is_some());
                }
                assert_eq!(exo[settings]["timeout"], 5);
                assert_ne!(
                    exo[settings]["baseURL"], "http://127.0.0.1:1/p/one/v1/",
                    "the route is still updated"
                );
            }
            connect("one", &["gpt-a", "gpt-new", "odd"]);
            assert_eq!(read(), saved);

            // Another provider may not support the same things.
            connect("two", &["gpt-a"]);
            for (section, _, key, package) in layouts {
                let exo = &read()[section]["exoproxy"];
                assert_ne!(exo[key], package);
                assert_eq!(
                    (
                        exo["models"]["gpt-a"]["name"].as_str(),
                        exo["models"]["gpt-a"].get("limit")
                    ),
                    (Some("gpt-a"), None)
                );
            }

            // A combined list names the provider in each model, whichever comes first.
            let (first, second) = ("exo/one/a", "exo/two/b");
            connect("one", &[first, second]);
            let mut edited = read();
            edited["providers"]["exoproxy"]["models"][second] = own.clone();
            fs::write(&path, edited.to_string()).unwrap();
            connect("two", &[second, first]);
            assert_eq!(read()["providers"]["exoproxy"]["models"][second], own);

            // With a level picked in Exo, or a model that can't think, there is nothing to choose.
            connect("one", &["exo/one@high/a", "exo/one/gpt-4o"]);
            assert_eq!(
                read()["providers"]["exoproxy"]["models"],
                json!({
            "exo/one@high/a": { "name": "a (one, high)" }, "exo/one/gpt-4o": { "name": "gpt-4o (one)" } })
            );
        },
    );
}

fn ids(all: &[&str]) -> Vec<String> {
    all.iter().map(|id| id.to_string()).collect()
}

fn all_text(app: &str) -> String {
    places(app)
        .iter()
        .filter(|p| !is_exo_file(p))
        .filter_map(|p| p.read().unwrap())
        .collect()
}

/// Apps whose settings hold one model, not a list. Codex's list is a separate
/// catalog that only an installed Codex can produce, and b3 code asks Exo for its own.
const ONE_MODEL: &[&str] = &["gemini", "cli", "codex", "b3code"];

#[test]
fn every_app_can_mix_providers_change_them_and_go_back() {
    isolated(
        "tests::every_app_can_mix_providers_change_them_and_go_back",
        || {
            let mixed = ids(&[
                "exo/one/gpt-5",
                "exo/two/org/model:free",
                "exo/three/gpt-5",
                "exo/one/gpt-5",
            ]);
            let fewer = ids(&["exo/three/gpt-5", "exo/one/gpt-5"]);
            for (app, _) in APPS {
                let home = fresh_profile();
                seed(app);
                let start = everything(&home);
                let said = set(app, &test_config(), &mixed, false).unwrap();
                assert!(
                    said.ends_with("now has 3 models from 3 providers."),
                    "{said}"
                );
                assert_eq!(app_models(app), mixed[..3], "{app}");
                assert_readable(app);
                assert!(is_connected(app), "{app}");
                let shown = |id: &str| {
                    let text = all_text(app);
                    text.contains(id) || text.contains(&id.replacen("exo/", "exo-claude/", 1))
                };
                let asks_exo = *app == "b3code";
                assert!(
                    asks_exo || shown("exo/one/gpt-5"),
                    "{app}: the default is missing"
                );
                if !ONE_MODEL.contains(app) {
                    assert!(
                        mixed.iter().all(|id| shown(id)),
                        "{app}:\n{}",
                        all_text(app)
                    );
                }
                let first = everything(&home);

                set(app, &test_config(), &fewer, false).unwrap();
                assert_eq!(app_models(app), fewer, "{app}");
                assert!(
                    !shown("exo/two/"),
                    "{app} still offers the removed provider"
                );
                assert!(
                    asks_exo || shown("exo/three/gpt-5"),
                    "{app}: the new default is missing"
                );
                assert!(!is_listed("exo/two/org/model:free"));

                undo_last(app).unwrap();
                assert_eq!(app_models(app), mixed[..3], "{app}, after undo");
                assert_eq!(first, everything(&home), "{app}, after undo");

                // Connecting a single provider ends the combined list.
                connect(app, "one", "gpt-5").unwrap();
                assert!(app_models(app).is_empty(), "{app}");
                assert!(!shown("exo/"), "{app}:\n{}", all_text(app));
                undo_last(app).unwrap();
                assert_eq!(app_models(app), mixed[..3], "{app}");

                remove_exo(app).unwrap();
                assert!(app_models(app).is_empty(), "{app}");
                assert_eq!(start, everything(&home), "{app}, after removal");
            }
        },
    );
}

#[test]
fn long_lists_are_written_whole() {
    isolated("tests::long_lists_are_written_whole", || {
        let long: Vec<String> = (0..MAX_MODELS)
            .map(|n| format!("exo/one/model-{n:03}"))
            .collect();
        for (app, _) in APPS.iter().filter(|(app, _)| !ONE_MODEL.contains(app)) {
            fresh_profile();
            set(app, &test_config(), &long, false).unwrap();
            let text = all_text(app);
            let missing: Vec<_> = long.iter().filter(|id| !text.contains(&id[8..])).collect();
            assert!(missing.is_empty(), "{app} lost {missing:?}");
        }
    });
}

#[test]
fn a_list_that_cannot_work_is_refused_and_changes_nothing() {
    isolated(
        "tests::a_list_that_cannot_work_is_refused_and_changes_nothing",
        || {
            let too_many: Vec<String> = (0..=MAX_MODELS).map(|n| format!("exo/one/m{n}")).collect();
            let bad: [Vec<String>; 6] = [
                vec![],
                ids(&["gpt-5"]),
                ids(&["exo/gone/gpt-5"]),
                ids(&["exo/one/"]),
                ids(&["exo/one/a\"b"]),
                too_many,
            ];
            for (app, _) in APPS {
                let home = fresh_profile();
                seed(app);
                let start = everything(&home);
                for list in &bad {
                    set(app, &test_config(), list, false).unwrap_err();
                }
                assert_eq!(start, everything(&home), "{app}");
                assert!(app_models(app).is_empty() && history(app).unwrap().is_empty());
            }
            assert!(set("nope", &test_config(), &ids(&["exo/one/m"]), false).is_err());
        },
    );
}

/// Checked against the real programs: the names and folders they read.
#[test]
fn gemini_and_hermes_get_settings_where_the_real_apps_read_them() {
    isolated(
        "tests::gemini_and_hermes_get_settings_where_the_real_apps_read_them",
        || {
            let home = fresh_profile();
            let env = config::gemini_env_path();
            fs::create_dir_all(env.parent().unwrap()).unwrap();
            // What an older Exo left behind, next to the user's own lines.
            fs::write(&env, "MINE=1\nOPENAI_BASE_URL=http://127.0.0.1:1/p/one/v1\nOPENAI_API_KEY=exo-local-key\nOPENAI_MODEL=exo/one/old\nGEMINI_API_KEY=own\n").unwrap();
            let settings = config::gemini_settings_path();
            fs::write(
                &settings,
                r#"{"theme":"x","security":{"auth":{"selectedType":"oauth-personal"}}}"#,
            )
            .unwrap();
            set(
                "gemini",
                &test_config(),
                &ids(&["exo/one/gpt-5", "exo/two/org/model:free"]),
                false,
            )
            .unwrap();
            let text = fs::read_to_string(&env).unwrap();
            assert!(
                text.contains("MINE=1\n") && !text.contains("OPENAI_") && !text.contains("=own"),
                "{text}"
            );
            assert!(
                text.contains("/p/one\nGEMINI_API_KEY=exo-local-key\nGEMINI_MODEL=exo/one/gpt-5\n"),
                "{text}"
            );
            let now: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
            assert_eq!(
                (
                    now["theme"].as_str(),
                    now["security"]["auth"]["selectedType"].as_str()
                ),
                (Some("x"), Some("gemini-api-key"))
            );
            remove_exo("gemini").unwrap();
            assert!(fs::read_to_string(&env)
                .unwrap()
                .contains("GEMINI_API_KEY=own"));
            assert!(fs::read_to_string(&settings)
                .unwrap()
                .contains("oauth-personal"));

            set("hermes", &test_config(), &ids(&["exo/one/gpt-5"]), false).unwrap();
            let folder = if cfg!(windows) {
                home.join("local").join("hermes")
            } else {
                home.join(".hermes")
            };
            assert!(folder.join("config.yaml").exists());
        },
    );
}

#[test]
fn codex_rejects_bad_backups_and_isolates_profile_history() {
    isolated(
        "tests::codex_rejects_bad_backups_and_isolates_profile_history",
        || {
            let home = fresh_profile();
            seed("codex");
            let start = everything(&home);
            let first_file = codex_config_path();
            let backup = config::codex_backup_path();
            fs::create_dir_all(&backup).unwrap();
            assert!(connect("codex", "one", "gpt-5").is_err());
            assert_eq!(everything(&home), start);
            fs::remove_dir(&backup).unwrap();
            connect("codex", "one", "gpt-5").unwrap();
            assert_eq!(fs::read(&backup).unwrap(), start[&first_file]);
            let saved = fs::read(&first_file).unwrap();
            std::env::set_var("CODEX_HOME", home.join("another-codex"));
            assert_ne!(backup, config::codex_backup_path());
            assert!(undo_last("codex").is_err());
            assert!(replace("codex", wiring::restore_codex_backup).is_err());
            let original = "# the second profile\nmodel = 'my-model'\n";
            atomic_write_file(&codex_config_path(), original.as_bytes()).unwrap();
            connect("codex", "two", "gpt-5").unwrap();
            replace("codex", wiring::restore_codex_backup).unwrap();
            assert_eq!(fs::read_to_string(codex_config_path()).unwrap(), original);
            assert_eq!(fs::read(&first_file).unwrap(), saved);
        },
    );
}

#[test]
fn failed_activation_and_unreadable_results_restore_every_original() {
    isolated(
        "tests::failed_activation_and_unreadable_results_restore_every_original",
        || {
            let home = fresh_profile();
            seed("codex");
            atomic_write_file(
                &codex_config_path().with_file_name("models_cache.json"),
                b"{}",
            )
            .unwrap();
            let start = everything(&home);
            let result = activate_codex(
                || connect_unsafely("codex", "two", "gpt-5"),
                || Err("save refused".into()),
            );
            assert!(result.unwrap_err().contains("save refused"));
            assert!(history("codex").unwrap().is_empty());
            assert_eq!(everything(&home), start);
            assert!(get_user_env_var("EXO_PROXY_KEY").is_empty());
            let result = apply("codex", || {
                fs::write(codex_config_path(), [0xff, 0xfe]).unwrap();
                Ok("should fail read-back".into())
            });
            assert!(result.is_err());
            assert_eq!(everything(&home), start);
        },
    );
}

#[test]
fn codex_direct_references_only_a_matching_user_managed_variable() {
    isolated(
        "tests::codex_direct_references_only_a_matching_user_managed_variable",
        || {
            let home = fresh_profile();
            let mut cfg = test_config();
            let wire = |cfg: &ProxyConfig| {
                apply("codex", || {
                    wiring::wire_codex(cfg, Some("one"), false, None, &[])
                })
            };
            let start = everything(&home);
            cfg.providers.get_mut("one").unwrap().env_key = "NOT A VARIABLE".into();
            assert!(wire(&cfg).is_err());
            cfg.providers.get_mut("one").unwrap().env_key = "TEST_DIRECT_API_KEY".into();
            assert!(wire(&cfg).is_err());
            assert!(get_user_env_var("TEST_DIRECT_API_KEY").is_empty());
            set_user_env_var("TEST_DIRECT_API_KEY", "unrelated");
            assert!(wire(&cfg).is_err());
            assert_eq!(get_user_env_var("TEST_DIRECT_API_KEY"), "unrelated");
            assert_eq!(everything(&home), start);
            set_user_env_var("TEST_DIRECT_API_KEY", "synthetic-one");
            wire(&cfg).unwrap();
            let text = fs::read_to_string(codex_config_path()).unwrap();
            assert!(text.contains("TEST_DIRECT_API_KEY"));
            assert!(!text.contains("synthetic-one"));
            undo_last("codex").unwrap();
            assert_eq!(get_user_env_var("TEST_DIRECT_API_KEY"), "synthetic-one");
        },
    );
}
