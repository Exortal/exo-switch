use super::api::{act, overview, Action};
use super::native::{files, wrap};
use super::skills::{description, dir_of, shared_dir};
use super::{app_dir, texts, APPS};
use crate::app_settings::tests::{fresh_profile, isolated_at};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn run(name: &str, body: fn()) {
    isolated_at(&format!("shared::tests::{name}"), body);
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// An empty profile where every app has been started once.
fn all_apps() -> PathBuf {
    let home = fresh_profile();
    APPS.iter()
        .for_each(|(app, _)| fs::create_dir_all(app_dir(app)).unwrap());
    home
}

fn go(action: Value) -> Result<String, String> {
    act(serde_json::from_value::<Action>(action).unwrap())
}

fn ok(action: Value) -> String {
    go(action).unwrap()
}

fn stdio() -> Value {
    json!({ "type": "stdio", "command": "npx", "args": ["-y", "a b", "C:\\x \"y\""],
        "env": { "KEY": "v=1 'q' ü" } })
}

fn http() -> Value {
    json!({ "type": "http", "url": "https://example.test/mcp?a=1", "headers": { "Authorization": "Bearer x: y" } })
}

fn add(name: &str, spec: Value, apps: &[&str]) -> Result<String, String> {
    go(json!({ "do": "save_server", "server": { "name": name, "spec": spec, "apps": apps } }))
}

fn all_ids() -> Vec<&'static str> {
    APPS.iter().map(|(app, _)| *app).collect()
}

fn server_states(name: &str) -> BTreeMap<String, String> {
    let all = overview().unwrap();
    let list = all["servers"]["servers"].as_array().unwrap().clone();
    let server = list.into_iter().find(|s| s["name"] == name).unwrap();
    serde_json::from_value(server["states"].clone()).unwrap()
}

/// Every file of every app and of Exo, except the undo steps.
fn snapshot(home: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !path.ends_with("app_history") {
                    walk(&path, out);
                }
            } else {
                out.insert(path.clone(), read(&path));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(home, &mut out);
    out
}

const TOML: &str = "# mine\r\nmodel = \"m\" # keep\r\n\r\n[mcp_servers.own]\r\ncommand = \"own\" # yes\r\nstartup_timeout_sec = 5\r\n\r\n[projects.x]\r\ntrust_level = \"trusted\"\r\n";

fn own_text(app: &str) -> String {
    let own = json!({ "command": "own", "timeout": 5 });
    match app {
        "codex" | "grok" => TOML.to_string(),
        "deepseek" => "# mine\n- id: x\n  name: \"y\" # keep\n- insert:\n    - id: own\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config:\n        serverName: own\n".to_string(),
        "opencode" => format!("{:#}\n", json!({ "theme": "dark", "mcp": { "own": { "type": "local", "command": ["own"], "timeout": 5 } } })),
        _ => format!("{:#}\n", json!({ "theme": "dark", "mcpServers": { "own": own } })),
    }
}

#[test]
fn a_server_reaches_every_app_and_undo_takes_it_back() {
    run("a_server_reaches_every_app_and_undo_takes_it_back", || {
        for spec in [stdio(), http()] {
            let home = all_apps();
            APPS.iter()
                .for_each(|(app, _)| write(&files(app)[0], &own_text(app)));
            let before = snapshot(&home);

            add("shared-1", spec.clone(), &all_ids()).unwrap();
            for (app, _) in APPS {
                assert_eq!(server_states("shared-1")[*app], "on", "{app}");
                let text = read(&files(app)[0]);
                assert!(text.contains("own"), "{app}: {text}");
            }
            let toml = read(&files("codex")[0]);
            assert!(
                toml.starts_with("# mine\r\nmodel = \"m\" # keep\r\n"),
                "{toml}"
            );
            assert!(
                toml.contains("command = \"own\" # yes\r\nstartup_timeout_sec = 5\r\n"),
                "{toml}"
            );
            assert!(
                !toml.replace("\r\n", "").contains('\n'),
                "line ends stay the same"
            );
            assert!(read(&files("deepseek")[0]).contains("name: \"y\" # keep\n"));

            ok(json!({ "do": "undo" }));
            assert_eq!(snapshot(&home), before);

            // Added again and removed by hand instead: the user's servers are still there.
            add("shared-1", spec.clone(), &all_ids()).unwrap();
            ok(json!({ "do": "delete_server", "name": "shared-1" }));
            for (app, _) in APPS {
                let text = read(&files(app)[0]);
                assert!(
                    !text.contains("shared-1") && text.contains("own"),
                    "{app}: {text}"
                );
            }
        }
    });
}

#[test]
fn every_app_gets_its_own_format() {
    run("every_app_gets_its_own_format", || {
        all_apps();
        add("s", stdio(), &all_ids()).unwrap();
        add("h", http(), &all_ids()).unwrap();
        let json_of = |app: &str| -> Value { serde_json::from_str(&read(&files(app)[0])).unwrap() };
        let toml_of = |app: &str| -> toml::Value { toml::from_str(&read(&files(app)[0])).unwrap() };

        let codex = toml_of("codex");
        assert_eq!(
            codex["mcp_servers"]["s"]["env"]["KEY"].as_str(),
            Some("v=1 'q' ü")
        );
        assert_eq!(
            codex["mcp_servers"]["s"]["args"][2].as_str(),
            Some("C:\\x \"y\"")
        );
        assert!(codex["mcp_servers"]["h"]["http_headers"]
            .get("Authorization")
            .is_some());
        assert!(codex["mcp_servers"]["h"].get("type").is_none());
        assert!(toml_of("grok")["mcp_servers"]["h"].get("headers").is_some());

        let gemini = json_of("gemini");
        assert!(
            gemini["mcpServers"]["h"]["httpUrl"].is_string()
                && gemini["mcpServers"]["h"]["url"].is_null()
        );
        let opencode = json_of("opencode");
        assert_eq!(opencode["mcp"]["s"]["command"][0], "npx");
        assert_eq!(opencode["mcp"]["s"]["type"], "local");
        assert_eq!(opencode["mcp"]["s"]["environment"]["KEY"], "v=1 'q' ü");
        assert_eq!(opencode["mcp"]["h"]["type"], "remote");
        assert_eq!(json_of("claude")["mcpServers"]["h"]["type"], "http");
        assert!(files("claude")[0].ends_with(".claude.json"));
        assert_eq!(json_of("kimi")["mcpServers"]["s"]["enabled"], true);
        assert!(json_of("pi")["mcpServers"]["s"]["enabled"].is_null());

        let line = read(&files("deepseek")[0]);
        let first: Value =
            serde_json::from_str(line.lines().next().unwrap().strip_prefix("- ").unwrap()).unwrap();
        assert_eq!(first["insert"][0]["id"], "exo-mcp-s");
        assert_eq!(first["insert"][0]["config"]["transport"], "stdio");
        assert_eq!(first["insert"][0]["config"]["serverName"], "s");
        assert!(line.contains("\"transport\":\"streamable-http\""));
    });
}

#[test]
fn windows_scripts_are_started_through_the_command_line() {
    let args = ["-y".to_string()];
    assert_eq!(
        wrap("npx", &args, true),
        ("cmd".into(), vec!["/c".into(), "npx".into(), "-y".into()])
    );
    assert_eq!(wrap("npx", &args, false).0, "npx");
    for other in ["node", "uvx", "cmd", "C:\\tools\\npx.exe"] {
        assert_eq!(wrap(other, &args, true).0, other);
    }
}

#[test]
fn the_apps_own_servers_are_never_replaced() {
    run("the_apps_own_servers_are_never_replaced", || {
        let home = all_apps();
        APPS.iter()
            .for_each(|(app, _)| write(&files(app)[0], &own_text(app)));
        let before = snapshot(&home);
        for (app, _) in APPS {
            // The other app must not be changed either.
            let other = if *app == "claude" { "gemini" } else { "claude" };
            let result = add("own", http(), &[other, app]);
            assert!(
                result
                    .unwrap_err()
                    .contains("already has its own server called own"),
                "{app}"
            );
            assert_eq!(snapshot(&home), before, "{app}");
        }
        // The very same server is simply taken over, with the user's extra settings.
        add(
            "own",
            json!({ "type": "stdio", "command": "own" }),
            &["codex", "claude"],
        )
        .unwrap();
        assert!(read(&files("codex")[0]).contains("startup_timeout_sec = 5"));
        assert_eq!(server_states("own")["gemini"], "own");
        // Renaming moves the entry and those settings.
        ok(json!({ "do": "save_server", "old": "own",
            "server": { "name": "renamed", "spec": http(), "apps": ["codex", "claude"] } }));
        let codex = read(&files("codex")[0]);
        assert!(
            !codex.contains("mcp_servers.own") && !codex.contains("command"),
            "{codex}"
        );
        assert!(codex.contains("startup_timeout_sec = 5"), "{codex}");
        let claude: Value = serde_json::from_str(&read(&files("claude")[0])).unwrap();
        assert_eq!(claude["mcpServers"]["renamed"]["timeout"], 5);
        assert!(
            claude["mcpServers"]["own"].is_null()
                && claude["mcpServers"]["renamed"]["command"].is_null()
        );
        assert_eq!(claude["theme"], "dark");
    });
}

#[test]
fn a_changed_or_missing_entry_is_shown_and_repaired() {
    run("a_changed_or_missing_entry_is_shown_and_repaired", || {
        all_apps();
        add("s", http(), &all_ids()).unwrap();
        for (app, _) in APPS {
            let file = files(app)[0].clone();
            write(&file, &read(&file).replace("example.test", "other.test"));
            assert_eq!(server_states("s")[*app], "changed", "{app}");
            ok(json!({ "do": "toggle_server", "name": "s", "app": app, "on": true }));
            assert_eq!(server_states("s")[*app], "on", "{app}");
            fs::remove_file(&file).unwrap();
            assert_eq!(server_states("s")[*app], "missing", "{app}");
            ok(json!({ "do": "toggle_server", "name": "s", "app": app, "on": true }));
            assert_eq!(server_states("s")[*app], "on", "{app}");
            ok(json!({ "do": "toggle_server", "name": "s", "app": app, "on": false }));
            assert_eq!(server_states("s")[*app], "off", "{app}");
            assert!(!read(&file).contains("example.test"), "{app}");
        }
    });
}

#[test]
fn unreadable_files_are_left_alone() {
    run("unreadable_files_are_left_alone", || {
        let home = all_apps();
        let broken = |app: &str| match app {
            "codex" | "grok" => "x = = 1",
            "deepseek" => "plugins: {}",
            _ => "{ // note\n \"a\": 1 }",
        };
        APPS.iter()
            .for_each(|(app, _)| write(&files(app)[0], broken(app)));
        for (app, _) in APPS {
            let result = add("s", stdio(), &[app]);
            assert!(
                result.unwrap_err().starts_with("Nothing was changed."),
                "{app}"
            );
            assert_eq!(read(&files(app)[0]), broken(app));
        }
        assert!(overview().unwrap()["servers"]["servers"]
            .as_array()
            .unwrap()
            .is_empty());
        // One broken app doesn't stop the others.
        write(&files("claude")[0], "{}");
        add("s", stdio(), &["claude"]).unwrap();
        assert_eq!(server_states("s")["claude"], "on");
        assert_eq!(server_states("s")["gemini"], "unknown");
        // A section of the wrong kind isn't thrown away.
        write(&files("codex")[0], "mcp_servers = 7\n");
        write(&files("gemini")[0], "{\"mcpServers\": []}");
        for app in ["codex", "gemini"] {
            let result = go(json!({ "do": "toggle_server", "name": "s", "app": app, "on": true }));
            assert!(result.unwrap_err().contains("isn't a list of servers"));
        }
        // Exo's own list too.
        let own = home.join("ExoProxy").join("shared.json");
        write(&own, "{\"servers\": 7}");
        assert!(add("t", stdio(), &[]).is_err());
        assert_eq!(read(&own), "{\"servers\": 7}");
    });
}

#[test]
fn servers_are_checked_first() {
    run("servers_are_checked_first", || {
        let home = all_apps();
        let long = "a".repeat(33);
        for name in ["", "a b", "a.b", "a/b", "é", long.as_str()] {
            assert!(add(name, stdio(), &[]).is_err(), "{name}");
        }
        let bad = [
            json!({ "type": "stdio", "command": "  " }),
            json!({ "type": "stdio", "command": "a", "env": { "A=B": "1" } }),
            json!({ "type": "http", "url": "example.test" }),
            json!({ "type": "http", "url": "file:///c:/x" }),
            json!({ "type": "http", "url": "https://a.test", "headers": { "X": "a\r\nY: b" } }),
        ];
        for spec in bad {
            assert!(add("ok", spec.clone(), &[]).is_err(), "{spec}");
        }
        let sse = json!({ "type": "sse", "url": "https://a.test/sse" });
        for app in ["codex", "pi", "deepseek"] {
            assert!(
                add("ok", sse.clone(), &[app]).unwrap_err().contains("SSE"),
                "{app}"
            );
        }
        assert!(add("node_repl", stdio(), &["codex"]).is_err());
        assert!(add("ok", stdio(), &["nope"]).is_err());
        let mut folder = stdio();
        folder["cwd"] = "D:\\work".into();
        assert!(add("ok", folder, &["opencode"])
            .unwrap_err()
            .contains("folder"));
        assert!(!home.join("ExoProxy").join("shared.json").exists());

        add(
            "a-b",
            sse,
            &[
                "claude", "gemini", "opencode", "omp", "kimi", "grok", "mcode",
            ],
        )
        .unwrap();
        let on = server_states("a-b").values().filter(|s| *s == "on").count();
        assert_eq!(on, 7, "{:?}", server_states("a-b"));
        assert!(add("A_b", stdio(), &[]).unwrap_err().contains("already"));

        // Nothing is created for an app that isn't there.
        fs::remove_dir_all(app_dir("grok")).unwrap();
        assert!(add("x", stdio(), &["claude", "grok"])
            .unwrap_err()
            .contains("isn't set up"));
        assert!(!app_dir("grok").exists());
        // But a server can still be switched off there.
        ok(json!({ "do": "delete_server", "name": "a-b" }));
    });
}

#[test]
fn servers_from_the_apps_can_be_taken_over() {
    run("servers_from_the_apps_can_be_taken_over", || {
        let home = all_apps();
        write(&files("codex")[0], "[mcp_servers.one]\ncommand = \"x\"\n[mcp_servers.two]\nurl = \"https://a.test\"\n[mcp_servers.node_repl]\ncommand = \"n\"\n[mcp_servers.off]\ncommand = \"n\"\nenabled = false\n");
        write(
            &files("claude")[0],
            &json!({ "mcpServers": {
            "one": { "command": "x", "args": [] },
            "two": { "type": "http", "url": "https://b.test" },
            "has space": { "command": "x" },
            "script": { "command": "cmd", "args": ["/c", "npx", "-y", "p"], "env": { "N": 1 } } } })
            .to_string(),
        );
        write(
            &files("opencode")[0],
            &json!({ "mcp": { "one": { "type": "local", "command": ["x"], "enabled": true } } })
                .to_string(),
        );
        write(&files("gemini")[0], "{ // broken\n}");
        let before = snapshot(&home);
        assert_eq!(overview().unwrap()["servers"]["waiting"], 3);

        let message = ok(json!({ "do": "import_servers" }));
        assert!(
            message.starts_with("Added 3 servers from your apps (left alone: "),
            "{message}"
        );
        for part in [
            "Claude Code has a different two",
            "has space can't be shared",
            "Gemini CLI's file",
        ] {
            assert!(message.contains(part), "{message}");
        }
        let states = server_states("one");
        assert_eq!(
            [&states["codex"], &states["claude"], &states["opencode"]],
            ["on"; 3]
        );
        assert_eq!(
            (
                server_states("two")["codex"].as_str(),
                server_states("two")["claude"].as_str()
            ),
            ("on", "own")
        );
        let all = overview().unwrap();
        let script = &all["servers"]["servers"][2];
        assert_eq!(
            (&script["name"], &script["spec"]["command"]),
            (&json!("script"), &json!("npx"))
        );
        assert_eq!(script["spec"]["env"]["N"], "1");
        assert_eq!(all["servers"]["waiting"], 0);
        // Only Exo's own list was written, and importing twice adds nothing.
        let mut after = snapshot(&home);
        after.remove(&home.join("ExoProxy").join("shared.json"));
        assert_eq!(after, before);
        assert!(ok(json!({ "do": "import_servers" })).starts_with("Added 0 servers"));
        ok(json!({ "do": "undo" }));
        assert_eq!(snapshot(&home), before);
    });
}

#[test]
fn undo_keeps_what_the_app_changed_since() {
    run("undo_keeps_what_the_app_changed_since", || {
        all_apps();
        write(&files("claude")[0], "{\"startups\": 1}");
        add("s", stdio(), &["claude", "codex"]).unwrap();
        let mut doc: Value = serde_json::from_str(&read(&files("claude")[0])).unwrap();
        doc["startups"] = 2.into();
        doc["mcpServers"]["later"] = json!({ "command": "z" });
        write(&files("claude")[0], &doc.to_string());
        ok(json!({ "do": "undo" }));
        let doc: Value = serde_json::from_str(&read(&files("claude")[0])).unwrap();
        assert_eq!(
            doc,
            json!({ "startups": 2, "mcpServers": { "later": { "command": "z" } } })
        );
        assert!(!files("codex")[0].exists());
        assert!(go(json!({ "do": "undo" }))
            .unwrap_err()
            .contains("nothing to undo"));
    });
}

fn instructions() -> Vec<Value> {
    overview().unwrap()["instructions"]["instructions"]
        .as_array()
        .unwrap()
        .clone()
}

fn text_state(app: &str) -> String {
    overview().unwrap()["instructions"]["states"][app]
        .as_str()
        .unwrap()
        .to_string()
}

fn add_text(name: &str, text: &str) -> String {
    ok(json!({ "do": "save_instructions", "name": name, "text": text }));
    instructions().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn instructions_are_shared_and_never_lose_the_users_text() {
    run(
        "instructions_are_shared_and_never_lose_the_users_text",
        || {
            let home = all_apps();
            write(&texts::file("claude"), "my own rules\r\n");
            let before = snapshot(&home);
            let id = add_text("Style", "Be brief.");
            assert_eq!(
                (text_state("claude").as_str(), text_state("codex").as_str()),
                ("own", "off")
            );

            for (app, _) in APPS {
                ok(json!({ "do": "toggle_instructions", "id": id, "app": app, "on": true }));
                assert_eq!(text_state(app), "on", "{app}");
                assert_eq!(read(&texts::file(app)).trim_end(), "Be brief.");
            }
            assert!(
                texts::file("claude").ends_with("CLAUDE.md")
                    && texts::file("gemini").ends_with("GEMINI.md")
            );
            // What was there before is in the list now, and can be switched back on.
            let saved = instructions()
                .into_iter()
                .find(|i| i["name"] == "From Claude Code")
                .unwrap();
            assert_eq!(saved["text"], "my own rules\r\n");
            ok(
                json!({ "do": "toggle_instructions", "id": saved["id"], "app": "claude", "on": true }),
            );
            assert_eq!(read(&texts::file("claude")).trim_end(), "my own rules");
            let style = &instructions()[0]["apps"];
            assert!(
                !style.as_array().unwrap().contains(&json!("claude")),
                "only one at a time"
            );

            // Editing reaches every app where it is on, and nowhere else.
            ok(json!({ "do": "save_instructions", "id": id, "name": "Style", "text": "Be kind." }));
            assert_eq!(read(&texts::file("codex")), "Be kind.\n");
            assert_eq!(read(&texts::file("claude")).trim_end(), "my own rules");

            // Undo goes back to the very start, although only ten steps are kept.
            for _ in 0..10 {
                ok(json!({ "do": "undo" }));
            }
            assert_eq!(snapshot(&home), before);
            assert!(go(json!({ "do": "undo" })).is_err());
        },
    );
}

#[test]
fn text_edited_in_an_app_is_kept() {
    run("text_edited_in_an_app_is_kept", || {
        all_apps();
        let id = add_text("Style", "Be brief.");
        let on = |app: &str, on: bool| {
            ok(json!({ "do": "toggle_instructions", "id": id, "app": app, "on": on }))
        };
        on("codex", true);
        on("grok", true);
        write(&texts::file("codex"), "Be brief. And polite.");
        assert_eq!(text_state("codex"), "changed");
        // Undo refuses rather than losing it.
        let error = go(json!({ "do": "undo" })).map(|_| ()).err();
        assert_eq!(error, None, "the newest step was for another app");
        on("grok", true);
        ok(json!({ "do": "save_instructions", "id": id, "name": "Style", "text": "Be quick." }));
        assert_eq!(read(&texts::file("codex")), "Be quick.\n");
        let kept = instructions()
            .into_iter()
            .find(|i| i["name"] == "From Codex")
            .unwrap();
        assert_eq!(kept["text"], "Be brief. And polite.");

        write(&texts::file("codex"), "Changed again");
        assert!(go(json!({ "do": "undo" }))
            .unwrap_err()
            .contains("changed after Exo wrote it"));
        assert_eq!(read(&texts::file("codex")), "Changed again");
        assert_eq!(read(&texts::file("grok")), "Be quick.\n", "all or nothing");
        // Switching off leaves an edited file, and removes an unedited one.
        on("codex", false);
        assert_eq!(read(&texts::file("codex")), "Changed again");
        on("grok", false);
        assert!(!texts::file("grok").exists());
    });
}

#[test]
fn the_rules_of_each_app_are_counted() {
    run("the_rules_of_each_app_are_counted", || {
        all_apps();
        let all = || {
            let done = crate::app_settings::look(super::rules::overview);
            done["apps"].clone()
        };
        let nothing = json!({ "ecc": false, "ecc_rules": 0, "instructions": false, "skills": 0, "agents": 0, "servers": 0, "hooks": 0 });
        for app in all_ids() {
            assert_eq!(all()[app], nothing, "{app}");
        }
        let claude = app_dir("claude");
        write(&claude.join("rules/ecc/common/testing.md"), "x");
        write(&claude.join("rules/ecc/rust/style.md"), "x");
        write(&claude.join("rules/ecc/rust/notes.txt"), "not a rule");
        write(&claude.join("agents/planner.md"), "x");
        write(&dir_of("claude").join("one/SKILL.md"), "x");
        fs::create_dir_all(dir_of("claude").join("not-a-skill")).unwrap();
        write(
            &claude.join("settings.json"),
            r#"{"hooks":{"Stop":[{},{}],"SessionStart":[{}]}}"#,
        );
        let block = "<!-- BEGIN CC-SWITCH ECC MANAGED -->\n### ECC Context: dev\n### ECC Rule (a.md)\nx\n### ECC Rule (b.md)\n<!-- END CC-SWITCH ECC MANAGED -->";
        write(&texts::file("codex"), &format!("Mine\n\n{block}\n"));
        add("docs", http(), &["codex"]).unwrap();
        let now = all();
        assert_eq!(
            now["claude"],
            json!({ "ecc": true, "ecc_rules": 2, "instructions": false, "skills": 1, "agents": 1, "servers": 0, "hooks": 3 })
        );
        assert_eq!(
            now["codex"],
            json!({ "ecc": true, "ecc_rules": 2, "instructions": true, "skills": 0, "agents": 0, "servers": 1, "hooks": 0 })
        );
        assert_eq!(now["gemini"], nothing);

        // One broken file is explained, and the other apps still show.
        write(&files("gemini")[0], "{ broken");
        assert!(all()["gemini"]["problem"].is_string());
        assert_eq!(all()["codex"], now["codex"]);
    });
}

#[test]
fn rules_that_cc_switch_put_there_stay() {
    run("rules_that_cc_switch_put_there_stay", || {
        all_apps();
        let block = "<!-- BEGIN CC-SWITCH ECC MANAGED -->\r\n### ECC Rule\r\n<!-- END CC-SWITCH ECC MANAGED -->";
        let file = texts::file("codex");
        write(&file, &format!("{block}\r\n"));
        assert_eq!(
            text_state("codex"),
            "off",
            "there is nothing of the user's own"
        );
        assert!(go(json!({ "do": "copy_instructions", "app": "codex" })).is_err());

        write(&file, &format!("Mine\r\n\r\n{block}\r\n\r\nMore"));
        ok(json!({ "do": "copy_instructions", "app": "codex" }));
        assert_eq!(
            (text_state("codex").as_str(), &instructions()[0]["text"]),
            ("on", &json!("Mine\n\nMore"))
        );

        let id = add_text("Style", "Be brief.");
        ok(json!({ "do": "toggle_instructions", "id": id, "app": "codex", "on": true }));
        assert_eq!(read(&file), format!("Be brief.\r\n\r\n{block}\r\n"));
        // CC Switch changing its own rules isn't a change to the user's text.
        write(&file, &read(&file).replace("ECC Rule", "New rule"));
        assert_eq!(text_state("codex"), "on");
        ok(json!({ "do": "toggle_instructions", "id": id, "app": "codex", "on": false }));
        assert_eq!(
            read(&file),
            format!("{}\r\n", block.replace("ECC Rule", "New rule"))
        );

        // Half a block isn't one.
        write(
            &file,
            "<!-- END CC-SWITCH ECC MANAGED -->\nx\n<!-- BEGIN CC-SWITCH ECC MANAGED -->",
        );
        assert_eq!(text_state("codex"), "own");
    });
}

#[test]
fn instructions_can_be_copied_from_an_app() {
    run("instructions_can_be_copied_from_an_app", || {
        all_apps();
        assert!(go(json!({ "do": "copy_instructions", "app": "gemini" })).is_err());
        write(&texts::file("gemini"), "\u{feff}Rules\r\n");
        write(&texts::file("codex"), "Rules\n");
        ok(json!({ "do": "copy_instructions", "app": "gemini" }));
        ok(json!({ "do": "copy_instructions", "app": "codex" }));
        let all = instructions();
        assert_eq!(all.len(), 1, "the same text is one entry");
        assert_eq!(all[0]["apps"], json!(["codex", "gemini"]));
        assert_eq!(read(&texts::file("gemini")), "\u{feff}Rules\r\n");
        assert_eq!(text_state("gemini"), "on");

        for (name, text) in [("", "x"), ("x", " \n ")] {
            assert!(go(json!({ "do": "save_instructions", "name": name, "text": text })).is_err());
        }
        let long = add_text("Long", &"x".repeat(40_000));
        let error =
            go(json!({ "do": "toggle_instructions", "id": long, "app": "mcode", "on": true }));
        assert!(error.unwrap_err().contains("32 KB"));
        ok(json!({ "do": "delete_instructions", "id": all[0]["id"] }));
        assert!(!texts::file("codex").exists() && !texts::file("gemini").exists());
        ok(json!({ "do": "undo" }));
        assert_eq!(read(&texts::file("codex")), "Rules\n");
    });
}

fn skill(app: &str, name: &str, text: &str) {
    write(&dir_of(app).join(name).join("SKILL.md"), text);
}

fn set_skill(name: &str, app: &str, on: bool) -> Result<String, String> {
    go(json!({ "do": "set_skills", "names": [name], "app": app, "on": on }))
}

fn skill_states(name: &str) -> Value {
    let all = super::skills::list().unwrap();
    let found = all["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == name)
        .cloned();
    found.map_or(Value::Null, |s| s["states"].clone())
}

#[test]
fn skills_are_linked_and_unlinked() {
    run("skills_are_linked_and_unlinked", || {
        let home = all_apps();
        skill(
            "claude",
            "review",
            "---\nname: review\ndescription: Reviews code\n---\nv1",
        );
        write(
            &dir_of("claude").join("review").join("sub").join("a.txt"),
            "part",
        );
        assert_eq!(skill_states("review"), json!({ "claude": "own" }));
        for app in ["codex", "grok"] {
            set_skill("review", app, true).unwrap();
        }
        assert_eq!(
            skill_states("review"),
            json!({ "claude": "own", "codex": "on", "grok": "on" })
        );
        assert_eq!(
            read(&dir_of("codex").join("review").join("sub").join("a.txt")),
            "part"
        );
        // One copy: an edit through one app shows in the other. The original is separate.
        skill("codex", "review", "v2");
        assert_eq!(read(&dir_of("grok").join("review").join("SKILL.md")), "v2");
        assert!(read(&dir_of("claude").join("review").join("SKILL.md")).ends_with("v1"));

        // Switching off removes the link and nothing behind it.
        set_skill("review", "codex", false).unwrap();
        assert!(!dir_of("codex").join("review").exists());
        assert_eq!(read(&shared_dir().join("review").join("SKILL.md")), "v2");
        assert!(set_skill("review", "claude", false)
            .unwrap_err()
            .contains("own copy"));
        assert!(dir_of("claude").join("review").join("SKILL.md").exists());

        ok(json!({ "do": "delete_skill", "name": "review" }));
        assert_eq!(skill_states("review"), json!({ "claude": "own" }));
        let removed: Vec<_> = fs::read_dir(home.join("ExoProxy").join("removed_skills"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(read(&removed[0].path().join("SKILL.md")), "v2");
    });
}

#[test]
fn many_things_are_switched_in_many_apps_at_once() {
    run("many_things_are_switched_in_many_apps_at_once", || {
        all_apps();
        let switch = |what: &str, on: bool, pairs: &[(&str, &str)]| {
            go(json!({ "do": "switch", "what": what, "on": on, "pairs": pairs }))
        };
        let sse = json!({ "type": "sse", "url": "https://example.test/sse" });
        add("one", http(), &[]).unwrap();
        add("old", sse, &[]).unwrap();
        // Codex can't use the older kind. The rest still goes through, as one step.
        let said = switch(
            "servers",
            true,
            &[
                ("one", "codex"),
                ("one", "claude"),
                ("old", "codex"),
                ("old", "claude"),
            ],
        )
        .unwrap();
        assert!(
            said.starts_with("Switched 3 on. 1 left alone: Codex doesn't support SSE"),
            "{said}"
        );
        assert_eq!(
            (
                server_states("one")["codex"].as_str(),
                server_states("one")["claude"].as_str()
            ),
            ("on", "on")
        );
        assert_eq!(
            (
                server_states("old")["codex"].as_str(),
                server_states("old")["claude"].as_str()
            ),
            ("off", "on")
        );
        ok(json!({ "do": "undo" }));
        assert!(server_states("one")
            .values()
            .chain(server_states("old").values())
            .all(|s| s == "off"));
        assert!(switch("servers", true, &[("old", "codex")])
            .unwrap_err()
            .contains("SSE"));

        let id = add_text("Style", "Be brief.");
        switch(
            "texts",
            true,
            &[(id.as_str(), "codex"), (id.as_str(), "gemini")],
        )
        .unwrap();
        assert_eq!(
            (text_state("codex").as_str(), text_state("gemini").as_str()),
            ("on", "on")
        );
        switch("texts", false, &[(id.as_str(), "codex")]).unwrap();
        assert_eq!(
            (text_state("codex").as_str(), text_state("gemini").as_str()),
            ("off", "on")
        );

        skill("claude", "a", "one");
        skill("claude", "b", "two");
        let said = switch(
            "skills",
            true,
            &[
                ("a", "codex"),
                ("b", "codex"),
                ("a", "grok"),
                ("a", "claude"),
            ],
        )
        .unwrap();
        assert!(
            said.starts_with("Switched 3 on. 1 left alone: Claude Code has its own copy"),
            "{said}"
        );
        assert_eq!(
            skill_states("a"),
            json!({ "claude": "own", "codex": "on", "grok": "on" })
        );

        for (what, pairs) in [
            ("skills", vec![]),
            ("skills", vec![("../x", "codex")]),
            ("servers", vec![("gone", "codex")]),
            ("servers", vec![("one", "nothing")]),
        ] {
            assert!(switch(what, true, &pairs).is_err(), "{what} {pairs:?}");
        }
    });
}

#[test]
fn sync_puts_back_what_is_switched_on() {
    run("sync_puts_back_what_is_switched_on", || {
        all_apps();
        let sync = || go(json!({ "do": "sync" }));
        assert_eq!(sync().unwrap(), "Everything is already in sync");
        add("docs", http(), &["codex", "claude"]).unwrap();
        let id = add_text("Style", "Be brief.");
        ok(json!({ "do": "toggle_instructions", "id": id, "app": "gemini", "on": true }));
        skill("claude", "a", "one");
        set_skill("a", "codex", true).unwrap();
        assert_eq!(sync().unwrap(), "Everything is already in sync");

        // Someone empties one app's settings, edits another's text, and deletes the shared copy.
        files("codex")
            .iter()
            .for_each(|f| fs::write(f, "").unwrap());
        write(&texts::file("gemini"), "My own words");
        fs::remove_dir_all(shared_dir().join("a")).unwrap();
        assert_eq!(
            (
                server_states("docs")["codex"].as_str(),
                text_state("gemini").as_str()
            ),
            ("missing", "changed")
        );
        assert_eq!(sync().unwrap(), "Put 3 back in place");
        assert_eq!(
            (
                server_states("docs")["codex"].as_str(),
                text_state("gemini").as_str()
            ),
            ("on", "on")
        );
        assert_eq!(skill_states("a")["codex"], "on");
        assert!(
            instructions()
                .iter()
                .any(|i| i["text"].as_str().unwrap().trim() == "My own words"),
            "the edit is kept"
        );
        ok(json!({ "do": "undo" }));
        assert_eq!(read(&texts::file("gemini")), "My own words");
        // What is switched off stays off.
        assert_eq!(server_states("docs")["gemini"], "off");

        // A file Exo can't read is said, and the rest is still put back.
        ok(json!({ "do": "sync" }));
        let broken = files("claude")[0].clone();
        write(&broken, "{ not json");
        write(&texts::file("gemini"), "Changed again");
        let problem = sync().unwrap_err();
        assert!(
            problem.contains("Put 1 back") && problem.contains("can't read Claude"),
            "{problem}"
        );
        assert_eq!(
            (read(&broken).as_str(), text_state("gemini").as_str()),
            ("{ not json", "on")
        );
    });
}

#[test]
fn skills_never_replace_or_leave_their_folder() {
    run("skills_never_replace_or_leave_their_folder", || {
        let home = all_apps();
        skill("claude", "a", "one");
        skill("claude", "b", "one");
        skill("codex", "b", "different");
        write(&home.join("secret").join("SKILL.md"), "secret");
        for name in [
            "",
            ".",
            "..",
            "../secret",
            "a/b",
            "a\\b",
            "C:",
            ".hidden",
            "a.",
            "a%b",
            "a\nb",
        ] {
            assert!(set_skill(name, "codex", true).is_err(), "{name:?}");
            assert!(
                go(json!({ "do": "delete_skill", "name": name })).is_err(),
                "{name:?}"
            );
        }
        assert!(set_skill("nothing", "codex", true)
            .unwrap_err()
            .contains("No app has"));
        assert!(set_skill("b", "codex", true)
            .unwrap_err()
            .contains("own copy"));
        let message =
            ok(json!({ "do": "set_skills", "names": ["a", "b"], "app": "codex", "on": true }));
        assert!(
            message.starts_with("Switched 1 of 2 skills on for Codex"),
            "{message}"
        );
        assert_eq!(
            read(&dir_of("codex").join("b").join("SKILL.md")),
            "different"
        );
        // Folders that aren't skills, and links whose copy is gone.
        fs::create_dir_all(dir_of("claude").join("notes")).unwrap();
        assert_eq!(skill_states("notes"), Value::Null);
        fs::remove_dir_all(shared_dir().join("a")).unwrap();
        set_skill("a", "codex", true).unwrap();
        assert_eq!(
            read(&dir_of("codex").join("a").join("SKILL.md")),
            "one",
            "made again"
        );
        fs::remove_dir_all(app_dir("grok")).unwrap();
        assert!(set_skill("a", "grok", true)
            .unwrap_err()
            .contains("isn't set up"));
    });
}

#[test]
fn descriptions_are_read_from_the_top_of_a_skill() {
    let cases = [
        (
            "---\nname: x\ndescription: Plain: text\n---\n",
            "Plain: text",
        ),
        (
            "\u{feff}---\r\ndescription: \"Quoted\"\r\nname: x\r\n---\r\n",
            "Quoted",
        ),
        (
            "---\ndescription: >-\n  Two\n  lines\nname: x\n---\n",
            "Two lines",
        ),
        ("---\nname: x\n---\ndescription: not this", ""),
        ("no header", ""),
        ("---\ndescription: never ends", ""),
        ("", ""),
    ];
    for (text, wanted) in cases {
        assert_eq!(description(text), wanted, "{text:?}");
    }
    assert_eq!(
        description(&format!("---\ndescription: {}\n---", "é".repeat(999)))
            .chars()
            .count(),
        300
    );
}

/// Reads this computer's own files and prints only counts. Changes nothing.
#[test]
#[ignore = "looks at the real apps on this computer"]
fn real_apps() {
    let started = std::time::Instant::now();
    let all = overview().unwrap();
    println!("servers waiting: {}", all["servers"]["waiting"]);
    println!("instructions: {}", all["instructions"]["states"]);
    println!("overview took {:?}", started.elapsed());
    let skills = super::skills::list().unwrap();
    println!(
        "skills: {}, {:?}",
        skills["skills"].as_array().unwrap().len(),
        started.elapsed()
    );
}
