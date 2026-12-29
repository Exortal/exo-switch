use super::api::{act, overview, Action};
use super::scan::scan;
use super::skills::{list, shared_dir};
use super::APPS;
use crate::app_settings::tests::{fresh_profile, isolated_at};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn run(name: &str, body: fn()) {
    isolated_at(&format!("shared::scan_tests::{name}"), body);
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn skill(dir: &Path, about: &str) {
    write(
        &dir.join("SKILL.md"),
        &format!("---\ndescription: {about}\n---\nText"),
    );
}

fn go(skills: &[&str], servers: &[&str]) -> Result<String, String> {
    act(serde_json::from_value::<Action>(
        json!({ "do": "add_found", "skills": skills, "servers": servers }),
    )
    .unwrap())
}

fn rows(found: &Value, kind: &str) -> Vec<Value> {
    found[kind].as_array().unwrap().clone()
}

fn row(found: &Value, kind: &str, name: &str) -> Value {
    rows(found, kind)
        .into_iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap()
}

/// Every file below `dir`, to see that nothing was changed.
fn files(dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        match path.is_dir() {
            true if path.ends_with("ExoProxy") => {}
            true => files(&path, out),
            false => drop(out.insert(path.display().to_string(), fs::read(&path).unwrap())),
        }
    }
}

#[test]
fn an_empty_computer_has_nothing() {
    run("an_empty_computer_has_nothing", || {
        fresh_profile();
        let found = scan().unwrap();
        for kind in ["skills", "servers", "plugins", "problems"] {
            assert!(rows(&found, kind).is_empty(), "{kind}: {found}");
        }
        assert!(go(&[], &[]).is_err());
        assert!(!shared_dir().exists());
    });
}

#[test]
fn finds_skills_everywhere() {
    run("finds_skills_everywhere", || {
        let home = fresh_profile();
        let project = home.join("work").join("shop");
        skill(&home.join(".agents/skills/agents-one"), "From agents");
        skill(&home.join(".cc-switch/skills/cc-one"), "From CC Switch");
        skill(&home.join(".claude/skills/listed"), "Claude's own");
        skill(&home.join(".cc-switch/skills/listed"), "The same name");
        skill(
            &home.join(".codex/skills/.system/built-in"),
            "Comes with Codex",
        );
        skill(
            &home.join(".codex/plugins/cache/market/tools/1.0/skills/codex-one"),
            "From a plugin",
        );
        skill(
            &home.join(".claude/plugins/marketplaces/m/plugins/p/skills/only-catalog"),
            "Not installed",
        );
        skill(&home.join("installed/skills/claude-one"), "From a plugin");
        skill(&home.join(".agents/skills/node_modules/junk"), "Junk");
        skill(
            &project.join(".claude/skills/project-one"),
            "From a project",
        );
        write(
            &home.join(".claude/plugins/installed_plugins.json"),
            &json!({ "plugins": { "p@m": [{ "installPath": home.join("installed") }], "odd": 3 } })
                .to_string(),
        );
        write(&home.join(".claude.json"),
            &json!({ "projects": { project.to_string_lossy(): {}, r"\\server\gone": {}, "relative": {}, home.join("deleted").to_string_lossy(): {} } }).to_string());

        let found = scan().unwrap();
        let place = |name: &str| {
            row(&found, "skills", name)["place"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(place("agents-one"), "Shared agent skills");
        assert_eq!(place("cc-one"), "CC Switch");
        assert_eq!(place("built-in"), "Codex");
        assert_eq!(place("codex-one"), "Codex plugin tools");
        assert_eq!(place("claude-one"), "Claude Code plugin p");
        assert_eq!(place("project-one"), "Project shop");
        assert_eq!(row(&found, "skills", "cc-one")["about"], "From CC Switch");
        let names: Vec<_> = rows(&found, "skills")
            .iter()
            .map(|r| r["name"].clone())
            .collect();
        assert!(
            !names.contains(&json!("only-catalog")) && !names.contains(&json!("junk")),
            "{names:?}"
        );
        assert!(rows(&found, "skills")
            .iter()
            .all(|r| r["listed"] == (r["name"] == "listed")));
        assert_eq!(rows(&found, "plugins").len(), 2);
    });
}

#[test]
fn takes_the_newest_version() {
    run("takes_the_newest_version", || {
        let home = fresh_profile();
        let cache = home.join(".codex/plugins/cache/m/tools");
        for (version, about) in [("1.9", "old"), ("1.10", "new")] {
            skill(&cache.join(version).join("skills/same"), about);
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let found = scan().unwrap();
        assert_eq!(rows(&found, "skills").len(), 1);
        assert_eq!(row(&found, "skills", "same")["about"], "new");
    });
}

#[test]
fn adds_only_what_was_chosen_and_found() {
    run("adds_only_what_was_chosen_and_found", || {
        let home = fresh_profile();
        skill(&home.join(".agents/skills/one"), "One");
        write(&home.join(".agents/skills/one/more/help.txt"), "help");
        skill(&home.join(".agents/skills/two"), "Two");
        skill(&home.join(".cursor/skills/one"), "Another one");
        skill(&home.join("secret/three"), "Not in a known place");
        let mut before = BTreeMap::new();
        files(&home, &mut before);

        let found = scan().unwrap();
        let one = home.join(".agents/skills/one");
        let ones: Vec<Value> = rows(&found, "skills")
            .into_iter()
            .filter(|r| r["name"] == "one")
            .collect();
        assert_eq!(ones.len(), 2);
        let first = ones
            .iter()
            .find(|r| r["place"] == "Shared agent skills")
            .unwrap();
        assert_eq!(
            fs::canonicalize(id(first)).unwrap(),
            fs::canonicalize(&one).unwrap()
        );
        assert_eq!(
            go(&[id(first)], &[]).unwrap(),
            "Added 1 skill. Now tick the apps that should have them"
        );
        assert_eq!(
            fs::read_to_string(shared_dir().join("one/more/help.txt")).unwrap(),
            "help"
        );
        assert!(!shared_dir().join("two").exists());
        // Another skill with that name doesn't replace it, and the rest still works.
        let other = ones.iter().find(|r| r["place"] == "Cursor").unwrap();
        let said = go(&[id(other), id(&row(&found, "skills", "two"))], &[]).unwrap();
        assert!(
            said.starts_with("Added 1 skill. 1 left out: There is a shared skill called one"),
            "{said}"
        );
        assert!(fs::read_to_string(shared_dir().join("one/SKILL.md"))
            .unwrap()
            .contains("description: One"));
        // The page can't name a folder that the scan doesn't find.
        for wrong in [
            home.join("secret/three"),
            home.join(".agents/skills/one/../../../secret/three"),
            home.clone(),
        ] {
            assert!(go(&[&wrong.to_string_lossy()], &[]).is_err());
        }
        let mut after = BTreeMap::new();
        files(&home, &mut after);
        assert_eq!(before, after);
        let listed = list().unwrap();
        assert_eq!(listed["skills"].as_array().unwrap().len(), 2);
        assert!(rows(&scan().unwrap(), "skills")
            .iter()
            .all(|r| r["listed"] == true));
    });
}

#[test]
fn finds_and_adds_servers() {
    run("finds_and_adds_servers", || {
        let home = fresh_profile();
        for (app, _) in APPS {
            fs::create_dir_all(super::app_dir(app)).unwrap();
        }
        let project = home.join("shop");
        let secret = json!({ "command": "npx", "args": ["--key", "sk-hidden"], "env": { "TOKEN": "hidden" } });
        write(
            &home.join(".cursor/mcp.json"),
            &json!({ "mcpServers": { "files": secret, "bad name": secret, "odd": 5 } }).to_string(),
        );
        write(&home.join(".codeium/windsurf/mcp_config.json"), "{ broken");
        write(&project.join(".mcp.json"), &json!({ "mcpServers": { "shop": { "url": "https://u:pw@shop.test/mcp?key=hidden" } } }).to_string());
        write(
            &project.join(".vscode/mcp.json"),
            &json!({ "servers": { "asks": { "command": "x", "args": ["${input:key}"] } } })
                .to_string(),
        );
        write(&home.join(".claude.json"), &json!({
            "mcpServers": { "mine": { "command": "own" } },
            "projects": { project.to_string_lossy(): { "mcpServers": { "local": { "command": "loc" } } } },
        }).to_string());
        fs::create_dir_all(home.join(".cc-switch")).unwrap();
        let db = rusqlite::Connection::open(home.join(".cc-switch/cc-switch.db")).unwrap();
        db.execute_batch("CREATE TABLE mcp_servers (id TEXT, name TEXT, server_config TEXT);
            INSERT INTO mcp_servers VALUES ('1','cc','{\"type\":\"stdio\",\"command\":\"cc\"}'), ('2','torn','{');").unwrap();
        drop(db);
        let mut before = BTreeMap::new();
        files(&home, &mut before);

        let found = scan().unwrap();
        let shown = found.to_string();
        assert!(
            !shown.contains("hidden") && !shown.contains("pw"),
            "{shown}"
        );
        let names: Vec<String> = rows(&found, "servers")
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            ["mine", "cc", "files", "bad name", "shop", "asks", "local"]
        );
        assert_eq!(
            row(&found, "servers", "shop")["about"],
            "https://shop.test/mcp"
        );
        assert!(
            row(&found, "servers", "asks")["problem"].is_string()
                && row(&found, "servers", "bad name")["problem"].is_string()
        );
        assert_eq!(rows(&found, "problems").len(), 1, "{found}");

        let ids: Vec<String> = rows(&found, "servers")
            .iter()
            .map(|r| id(r).to_string())
            .collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let said = go(&[], &ids).unwrap();
        assert!(said.starts_with("Added 5 servers. 2 left out"), "{said}");
        let mut after = BTreeMap::new();
        files(&home, &mut after);
        assert_eq!(before, after);
        let all = overview().unwrap()["servers"]["servers"].clone();
        let get = |name: &str| {
            all.as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == name)
                .unwrap()
                .clone()
        };
        assert_eq!(get("files")["spec"]["env"]["TOKEN"], "hidden");
        assert_eq!(get("files")["apps"], json!([]));
        assert_eq!(get("mine")["states"]["claude"], "on");
        assert!(go(&[], &ids).is_err() && go(&[], &["Cursor|nope"]).is_err());
        // One step takes all of it back.
        act(Action::Undo).unwrap();
        assert_eq!(overview().unwrap()["servers"]["servers"], json!([]));
    });
}

/// How long it takes on this computer. Shows only numbers and changes nothing.
#[test]
#[ignore]
fn speed_on_this_computer() {
    let start = std::time::Instant::now();
    let found = scan().unwrap();
    let new = |kind: &str| {
        rows(&found, kind)
            .iter()
            .filter(|r| r["listed"] != true)
            .count()
    };
    println!(
        "{:?}: {} skills, {} new; {} servers, {} new; {} plugins; {} problems",
        start.elapsed(),
        rows(&found, "skills").len(),
        new("skills"),
        rows(&found, "servers").len(),
        new("servers"),
        rows(&found, "plugins").len(),
        rows(&found, "problems").len()
    );
}
