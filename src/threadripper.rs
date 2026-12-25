//! Delegate to the installed CLI so Codex's evolving store and rollout formats,
//! backfill checks, pagination offsets, backups and journal share one implementation.
use crate::wiring::CODEX_MODEL_PROVIDER_ID;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use tokio::process::Command;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Status,
    Sync,
}

fn command(home: &Path, action: Action) -> Command {
    let mut cmd = Command::new("codex-threadripper");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.arg("--codex-home")
        .arg(home)
        .args(["--provider", CODEX_MODEL_PROVIDER_ID])
        .arg(match action {
            Action::Status => "status",
            Action::Sync => "sync",
        });
    #[cfg(test)]
    cmd.env_remove("CODEX_SQLITE_HOME");
    cmd
}

pub async fn run(Json(action): Json<Action>) -> Json<Value> {
    let home = crate::config::codex_config_path()
        .parent()
        .unwrap()
        .to_owned();
    if !home.is_dir() {
        return Json(json!({"ok":false,"message":"Codex home was not found. Set up Codex first."}));
    }
    if matches!(action, Action::Sync)
        && crate::wiring::read_codex_root_value("model_provider", "") != CODEX_MODEL_PROVIDER_ID
    {
        return Json(
            json!({"ok":false,"message":"Activate Codex with Exo Switch before aligning history."}),
        );
    }
    Json(match command(&home, action).output().await {
        Ok(out) => json!({
            "ok":out.status.success(), "partial":out.status.code()==Some(2),
            "message": format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim()
        }),
        Err(e) => {
            json!({"ok":false,"message":format!("Could not run codex-threadripper. Install the CLI on PATH and restart Exo Switch. {e}")})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;
    #[tokio::test]
    #[ignore = "requires codex-threadripper on PATH"]
    async fn cli_aligns_both_indexes_and_archived_rollouts() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("sqlite")).unwrap();
        fs::write(root.join("config.toml"), "model_provider = \"custom\"\n").unwrap();
        let rollout = root.join("rollout-test.jsonl");
        let event = "{\"type\":\"event_msg\"}\n";
        fs::write(&rollout,format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"abc\",\"model_provider\":\"openai\"}}}}\n{event}")).unwrap();
        for dir in [&root, &root.join("sqlite")] {
            let conn = Connection::open(dir.join("state_5.sqlite")).unwrap();
            conn.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY, model_provider TEXT, rollout_path TEXT, updated_at INTEGER, archived INTEGER)").unwrap();
            conn.execute(
                "INSERT INTO threads VALUES('abc','openai',?1,1,1)",
                [rollout.to_str().unwrap()],
            )
            .unwrap();
        }
        for action in [Action::Status, Action::Sync, Action::Sync] {
            let out = command(&root, action).output().await.unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        for dir in [&root, &root.join("sqlite")] {
            let conn = Connection::open(dir.join("state_5.sqlite")).unwrap();
            assert_eq!(
                conn.query_row(
                    "SELECT model_provider FROM threads WHERE archived=1",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                "custom"
            );
            assert!(dir.join("backups").exists());
        }
        let raw = fs::read_to_string(rollout).unwrap();
        assert_eq!(raw.split_once('\n').unwrap().1, event);
        assert_eq!(
            serde_json::from_str::<Value>(raw.lines().next().unwrap()).unwrap()["payload"]
                ["model_provider"],
            "custom"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
