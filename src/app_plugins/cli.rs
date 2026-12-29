//! Runs an app's own command-line program. Exo never answers a question for the
//! user: there is no input, so a program that wants to ask something stops.

use super::App;
use crate::chats::on_path;
use crate::config::home_dir;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Listing can include a slow look at an online catalog.
pub const LIST: Duration = Duration::from_secs(300);
pub const QUICK: Duration = Duration::from_secs(60);
pub const NETWORK: Duration = Duration::from_secs(300);
const DETAIL_LINES: usize = 10;
const DETAIL_CHARS: usize = 800;

pub struct Output {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// `None` when the app has no command on this computer.
pub fn find(app: &App) -> Option<PathBuf> {
    let own = (app.id == "codex")
        .then(|| std::env::var_os("CODEX_CLI_PATH"))
        .flatten()
        .map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Claude Code's own installer uses this folder, which older windows don't know yet.
    let extra = std::env::join_paths([home_dir().join(".local").join("bin")]).unwrap_or_default();
    own.filter(|p| p.is_absolute() && p.is_file())
        .or_else(|| on_path(app.command, &path))
        .or_else(|| on_path(app.command, &extra))
}

pub async fn run(app: &App, args: &[&str], limit: Duration) -> Result<Output, String> {
    let program = find(app).ok_or_else(|| {
        format!(
            "{} isn't installed as a terminal command (\"{}\").",
            app.name, app.command
        )
    })?;
    let dir = app.dir();
    if !dir.is_dir() {
        return Err(format!(
            "{} isn't set up on this computer. Start it once, then try again.",
            app.name
        ));
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&dir)
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .env("NO_COLOR", "1")
        .env_remove("FORCE_COLOR")
        .env("RUST_BACKTRACE", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if app.id == "codex" {
        command.env("CODEX_HOME", &dir);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Exo couldn't start {}: {e}.", app.command))?;
    let id = child.id();
    let stdout = child.stdout.take().ok_or("No plugin stdout")?;
    let stderr = child.stderr.take().ok_or("No plugin stderr")?;
    let work = async {
        tokio::try_join!(
            child.wait(),
            crate::plugins::read_limited(stdout),
            crate::plugins::read_limited(stderr)
        )
    };
    match tokio::time::timeout(limit, work).await {
        Ok(Ok((status, out, err))) => Ok(Output {
            ok: status.success(),
            out: String::from_utf8_lossy(&out).into_owned(),
            err: String::from_utf8_lossy(&err).into_owned(),
        }),
        Ok(Err(e)) => Err(format!(
            "Exo couldn't read the answer of {}: {e}.",
            app.command
        )),
        Err(_) => {
            stop_all(id).await;
            Err(format!(
                "{} didn't finish within {} seconds.",
                app.name,
                limit.as_secs()
            ))
        }
    }
}

/// On Windows a `.cmd` starts the real program below it, which would keep running.
async fn stop_all(id: Option<u32>) {
    #[cfg(windows)]
    if let Some(id) = id {
        let mut stop = Command::new("taskkill.exe");
        stop.args(["/T", "/F", "/PID", &id.to_string()])
            .creation_flags(0x0800_0000);
        let _ = stop
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    #[cfg(not(windows))]
    let _ = id;
}

/// JSON that may have ordinary lines around it.
pub fn json_in(text: &str) -> Option<Value> {
    let text = text.trim().trim_start_matches('\u{feff}');
    let starts = |l: &&str| l.starts_with(['{', '[']);
    serde_json::from_str(text)
        .ok()
        .or_else(|| {
            text.lines()
                .rev()
                .map(str::trim)
                .filter(starts)
                .find_map(|l| serde_json::from_str(l).ok())
        })
        .or_else(|| {
            let from = text.find(['{', '['])?;
            serde_json::Deserializer::from_str(&text[from..])
                .into_iter()
                .next()?
                .ok()
        })
}

/// What went wrong, in the program's own words, but never a page full of it.
pub fn detail(output: &Output) -> String {
    let tidy = |text: &str| {
        let lines = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("WARNING:"));
        let lines = lines.map(|l| {
            l.trim_start_matches('✘')
                .trim_start()
                .trim_start_matches("Error:")
                .trim()
        });
        lines.take(DETAIL_LINES).collect::<Vec<_>>().join("\n")
    };
    let text = [&output.err, &output.out]
        .into_iter()
        .map(|t| tidy(t))
        .find(|t| !t.is_empty());
    let text = text.unwrap_or_else(|| "The command failed without saying why.".to_string());
    if text.chars().count() <= DETAIL_CHARS {
        return text;
    }
    format!(
        "{}…",
        text.chars()
            .take(DETAIL_CHARS)
            .collect::<String>()
            .trim_end()
    )
}

pub async fn json(app: &App, args: &[&str], limit: Duration) -> Result<Value, String> {
    let output = run(app, args, limit).await?;
    if !output.ok {
        return Err(detail(&output));
    }
    json_in(&output.out).ok_or_else(|| {
        format!(
            "{} gave an answer Exo can't read. It may be too old or too new.",
            app.name
        )
    })
}
