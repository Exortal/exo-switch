//! Every change Exo makes to another app's settings goes through here:
//! nothing Exo can't read is overwritten, a failed change is put back, and
//! every change is remembered so it can be undone.

mod api;
mod draft;
pub mod merge;
mod models;
#[cfg(test)]
mod routing_tests;
mod strip;
#[cfg(test)]
pub(crate) mod tests;

pub use api::{last_change, list, remove, set_models, undo, undo_last};
pub use draft::{change, look, problem, Draft};
pub use models::{all_listed, is_listed, models};
pub use strip::mentions_exo;

use crate::config::{
    self, atomic_write_file, claude_desktop_dirs, claude_settings_path, codex_config_path,
    data_dir, deepseek_config_path, delete_user_env_var, gemini_env_path, get_user_env_var,
    opencode_config_path, set_user_env_var,
};
use crate::harnesses as h;
use merge::Format;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Undo steps kept per app. Older ones are folded together, so removing Exo
/// still goes back to the start.
const MAX_STEPS: usize = 10;

pub const APPS: &[(&str, &str)] = &[
    ("codex", "Codex"),
    ("claude", "Claude Desktop & Code"),
    ("opencode", "OpenCode"),
    ("gemini", "Gemini CLI"),
    ("deepseek", "DeepSeek Harness"),
    ("cli", "CLI Environment"),
    ("grok", "Grok Build"),
    ("openclaw", "OpenClaw"),
    ("hermes", "Hermes"),
    ("pi", "Pi"),
    ("omp", "Oh My Pi"),
    ("mcode", "MCode"),
    ("kimi", "Kimi Code"),
    ("agy", "Antigravity"),
    ("copilot", "Copilot CLI"),
    ("workbuddy", "WorkBuddy"),
    ("codebuddy", "CodeBuddy"),
    ("zcode", "ZCode"),
    ("qoder", "Qoder"),
    ("b3code", "b3 code"),
];

/// Undo steps for what is shared between apps are kept under this name.
pub const SHARED: &str = "shared";

fn label(app: &str) -> Result<&'static str, String> {
    if app == SHARED {
        return Ok("your shared tools");
    }
    APPS.iter()
        .find(|(id, _)| *id == app)
        .map(|(_, name)| *name)
        .ok_or_else(|| format!("Unknown app '{app}'."))
}

/// A settings file, or an environment variable when the format is `Var`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    at: PathBuf,
    format: Format,
}

impl Place {
    fn name(&self) -> std::borrow::Cow<'_, str> {
        self.at.to_string_lossy()
    }

    fn read(&self) -> Result<Option<String>, String> {
        if self.format == Format::Var {
            return Ok(Some(get_user_env_var(&self.name())).filter(|v| !v.is_empty()));
        }
        match fs::read(&self.at) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| self.problem("it isn't UTF-8 text")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(self.problem(&e.to_string())),
        }
    }

    fn write(&self, text: Option<&str>) -> Result<(), String> {
        let done = match (self.format, text) {
            (Format::Var, Some(value)) => {
                set_user_env_var(&self.name(), value);
                Ok(())
            }
            (Format::Var, None) => {
                delete_user_env_var(&self.name());
                Ok(())
            }
            (_, Some(text)) => atomic_write_file(&self.at, text.as_bytes()),
            (_, None) => match fs::remove_file(&self.at) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
        };
        done.map_err(|e| format!("Exo couldn't write {}: {e}.", self.name()))
    }

    fn problem(&self, why: &str) -> String {
        format!(
            "Nothing was changed. Exo can't safely edit {}: {why}. Fix the file and try again.",
            self.name()
        )
    }
}

/// Everything connecting `app` can change.
fn places(app: &str) -> Vec<Place> {
    let mut all = app_places(app);
    all.push(models::place(app));
    all
}

fn app_places(app: &str) -> Vec<Place> {
    let files = |format: Format, paths: Vec<PathBuf>| {
        paths
            .into_iter()
            .map(|at| Place { at, format })
            .collect::<Vec<_>>()
    };
    let one = |format: Format, path: PathBuf| files(format, vec![path]);
    let both = |dirs: Vec<PathBuf>| {
        let each = |d: PathBuf| [d.join("models.json"), d.join("settings.json")];
        files(Format::Json, dirs.into_iter().flat_map(each).collect())
    };
    match app {
        "codex" => {
            let config = codex_config_path();
            let mut all = one(
                Format::Json,
                config.with_file_name("exo_model_catalog.json"),
            );
            all.extend(one(Format::Toml, config));
            all
        }
        "claude" => {
            let (normal, third_party) = claude_desktop_dirs();
            let library = third_party.join("configLibrary");
            let profile = format!("{}.json", config::EXO_CLAUDE_DESKTOP_PROFILE_ID);
            files(
                Format::Json,
                vec![
                    claude_settings_path(),
                    normal.join("claude_desktop_config.json"),
                    third_party.join("claude_desktop_config.json"),
                    library.join(profile),
                    library.join("_meta.json"),
                    config::claude_desktop_aliases_path(),
                ],
            )
        }
        "opencode" => one(Format::Json, opencode_config_path()),
        "gemini" => {
            let mut all = one(Format::Lines, gemini_env_path());
            all.extend(one(Format::Json, config::gemini_settings_path()));
            all
        }
        "deepseek" => {
            let credentials = config::dsh_home_dir().join(".credentials.yaml");
            let mut all = files(Format::Yaml, crate::wiring::dsh_patch_targets());
            all.extend(one(Format::Lines, credentials));
            all.extend(one(Format::Json, deepseek_config_path()));
            all
        }
        "cli" => files(
            Format::Var,
            ["OPENAI_BASE_URL", "OPENAI_API_KEY", "OPENAI_MODEL"]
                .map(PathBuf::from)
                .to_vec(),
        ),
        "grok" => one(Format::Toml, h::grok_config_path()),
        "openclaw" => one(Format::Json, h::openclaw_config_path()),
        "hermes" => one(Format::Yaml, h::hermes_config_path()),
        "pi" => both(vec![h::pi_agent_dir()]),
        "omp" => {
            let dir = h::omp_agent_dir();
            files(
                Format::Yaml,
                vec![dir.join("models.yml"), dir.join("config.yml")],
            )
        }
        "mcode" => one(Format::Yaml, h::mcode_config_path()),
        "kimi" => one(Format::Toml, h::kimi_config_path()),
        "agy" => one(Format::Json, h::agy_config_path()),
        "copilot" => files(
            Format::Json,
            vec![h::copilot_providers_path(), h::copilot_settings_path()],
        ),
        "workbuddy" => both(h::workbuddy_dirs()),
        "codebuddy" => both(vec![h::codebuddy_dir()]),
        "zcode" => one(Format::Json, h::zcode_provider_config_path()),
        "qoder" => files(
            Format::Json,
            h::qoder_dirs()
                .iter()
                .map(|d| d.join("settings.json"))
                .collect(),
        ),
        "b3code" => files(Format::Json, crate::b3code::settings_paths()),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Edit {
    place: Place,
    before: Option<String>,
    after: Option<String>,
}

/// One change to one app, as stored on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Step {
    time: String,
    what: String,
    edits: Vec<Edit>,
}

/// What Exo keeps in memory about these files.
fn reload() {
    models::reload();
    crate::proxy::reload_claude_model_aliases();
}

fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn history_dir(app: &str) -> PathBuf {
    let path = data_dir().join("app_history").join(app);
    if app == "codex" {
        path.join(config::codex_profile_id())
    } else {
        path
    }
}

/// Oldest first.
fn history(app: &str) -> Result<Vec<(PathBuf, Step)>, String> {
    let dir = history_dir(app);
    let mut files: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Exo couldn't read {}: {e}.", dir.display())),
    };
    files.retain(|p| p.extension().is_some_and(|e| e == "json"));
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let step = fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
                .map_err(|e| format!("Exo couldn't read its undo file {}: {e}.", path.display()))?;
            Ok((path, step))
        })
        .collect()
}

fn save(path: &Path, step: &Step) -> Result<(), String> {
    let body = serde_json::to_vec(step).map_err(|e| e.to_string())?;
    atomic_write_file(path, &body)
}

fn record(app: &str, what: &str, edits: Vec<Edit>) -> Result<(), String> {
    record_with_commit(app, what, edits, || Ok(()))
}

fn record_with_commit(
    app: &str,
    what: &str,
    edits: Vec<Edit>,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if edits.is_empty() {
        return commit();
    }
    let mut steps = history(app)?;
    let last = steps
        .last()
        .and_then(|(p, _)| p.file_stem()?.to_str()?.parse::<u64>().ok());
    let path = history_dir(app).join(format!("{:08}.json", last.unwrap_or(0) + 1));
    let step = Step {
        time: chrono::Local::now().to_rfc3339(),
        what: what.to_string(),
        edits,
    };
    save(&path, &step)?;
    if let Err(error) = commit() {
        if let Err(e) = fs::remove_file(&path) {
            return Err(format!(
                "{error} Could not remove the unused undo step: {e}."
            ));
        }
        return Err(error);
    }
    steps.push((path, step));
    // The new step is safe already, so a failed tidy-up only keeps one step too many.
    if steps.len() > MAX_STEPS {
        if let Ok(folded) = fold(&steps[0].1, &steps[1].1) {
            if save(&steps[1].0, &folded).is_ok() {
                let _ = fs::remove_file(&steps[0].0);
            }
        }
    }
    Ok(())
}

/// One step that undoes both, with the user's edits in between kept.
fn fold(first: &Step, second: &Step) -> Result<Step, String> {
    let mut edits = second.edits.clone();
    for old in &first.edits {
        match edits.iter_mut().find(|e| e.place == old.place) {
            Some(new) => {
                new.before = merge::rewind(
                    old.place.format,
                    new.before.as_deref(),
                    old.after.as_deref(),
                    old.before.as_deref(),
                )?;
            }
            None => edits.push(old.clone()),
        }
    }
    Ok(Step {
        edits,
        ..second.clone()
    })
}

fn write_all(edits: &[Edit]) -> Result<(), String> {
    for (done, edit) in edits.iter().enumerate() {
        if let Err(e) = edit.place.write(edit.after.as_deref()) {
            return Err(put_back(&edits[..=done], e));
        }
    }
    Ok(())
}

/// Returns the original error, plus any file that couldn't be put back.
fn put_back(edits: &[Edit], error: String) -> String {
    let failed: Vec<String> = edits
        .iter()
        .filter(|e| e.place.read().ok().as_ref() != Some(&e.before))
        .filter_map(|e| e.place.write(e.before.as_deref()).err())
        .collect();
    if failed.is_empty() {
        error
    } else {
        format!(
            "{error} Putting the old settings back failed too: {}",
            failed.join(" ")
        )
    }
}

/// Runs `change`, which may write any of the app's settings, and remembers it for undo.
/// Refuses to start if a file has something in it that `change` could lose.
pub fn apply(app: &str, change: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    run(app, true, &[], change)
}

/// Like `apply`, for a change that replaces the whole file, so a broken one is fine.
pub fn replace(
    app: &str,
    change: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    run(app, false, &[], change)
}

fn run(
    app: &str,
    check: bool,
    list: &[String],
    change: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    run_with_commit(app, check, list, change, || Ok(()))
}

/// Activation also changes the global default. Commit that change only once all
/// app files and undo data have been saved, rolling them back on a failed save.
pub fn activate_codex(
    change: impl FnOnce() -> Result<String, String>,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    run_with_commit("codex", true, &[], change, commit)
}

fn run_with_commit(
    app: &str,
    check: bool,
    list: &[String],
    change: impl FnOnce() -> Result<String, String>,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    label(app)?;
    let _guard = one_at_a_time();
    let mut edits = Vec::new();
    for place in places(app) {
        let before = place.read()?;
        if let Some(text) = before.as_ref().filter(|_| check) {
            merge::check(place.format, text).map_err(|why| place.problem(&why))?;
        }
        edits.push(Edit {
            place,
            before,
            after: None,
        });
    }
    history(app)?;
    let initial_dummy =
        matches!(app, "codex" | "cli" | "deepseek") && get_user_env_var("EXO_PROXY_KEY").is_empty();
    let result = (|| {
        models::write(app, list)?;
        let message = change()?;
        for edit in &mut edits {
            edit.after = edit.place.read()?;
            if let Some(text) = edit.after.as_ref() {
                merge::check(edit.place.format, text).map_err(|why| edit.place.problem(&why))?;
            }
        }
        edits.retain(|edit| edit.before != edit.after);
        record_with_commit(app, &message, edits.clone(), commit)?;
        Ok(message)
    })();
    let result = result.map_err(|e| {
        if initial_dummy && get_user_env_var("EXO_PROXY_KEY") == "exo-local-key" {
            delete_user_env_var("EXO_PROXY_KEY");
        }
        put_back(&edits, e)
    });
    if result.is_ok() && app == "codex" {
        // Only invalidate regenerable cache data after every write has succeeded.
        let _ = fs::remove_file(codex_config_path().with_file_name("models_cache.json"));
    }
    reload();
    result
}

/// Takes back the newest `count` steps in one go. The files are only written
/// once every step has worked out.
fn rewind(app: &str, count: usize, strip_rest: bool) -> Result<bool, String> {
    let steps = history(app)?;
    let mut edits: Vec<Edit> = Vec::new();
    let mut load = |place: &Place| -> Result<usize, String> {
        if let Some(i) = edits.iter().position(|e| e.place == *place) {
            return Ok(i);
        }
        let text = place.read()?;
        edits.push(Edit {
            place: place.clone(),
            before: text.clone(),
            after: text,
        });
        Ok(edits.len() - 1)
    };
    let mut work: Vec<(usize, Edit)> = Vec::new();
    for (_, step) in steps.iter().rev().take(count) {
        for edit in &step.edits {
            work.push((load(&edit.place)?, edit.clone()));
        }
    }
    if strip_rest {
        for place in places(app) {
            load(&place)?;
        }
    }
    for (i, step) in work {
        let Edit {
            place, after: text, ..
        } = &mut edits[i];
        let back = merge::rewind(
            place.format,
            text.as_deref(),
            step.after.as_deref(),
            step.before.as_deref(),
        );
        match back {
            Ok(back) => *text = back,
            // Removing doesn't need the history, but it does need a readable file:
            // Exo's entries are taken out below.
            Err(_) if strip_rest && readable(place, text.as_deref()) => {}
            Err(why) => return Err(place.problem(&why)),
        }
    }
    if strip_rest {
        strip_all(app, &mut edits)?;
    }
    edits.retain(|e| e.before != e.after);
    let written = write_all(&edits);
    reload();
    written?;
    for (path, _) in steps.iter().rev().take(count) {
        fs::remove_file(path).map_err(|e| {
            format!(
                "The settings are back, but {} couldn't be deleted: {e}.",
                path.display()
            )
        })?;
    }
    if app == "codex" {
        // Codex rebuilds this list of models; an old one would hide the change.
        let _ = fs::remove_file(codex_config_path().with_file_name("models_cache.json"));
    }
    Ok(!edits.is_empty())
}

fn readable(place: &Place, text: Option<&str>) -> bool {
    text.is_none_or(|t| merge::check(place.format, t).is_ok())
}

fn strip_all(app: &str, edits: &mut [Edit]) -> Result<(), String> {
    let routed = edits
        .iter()
        .any(|e| e.after.as_deref().is_some_and(strip::mentions_exo));
    if !routed {
        return Ok(());
    }
    for Edit {
        place, after: text, ..
    } in edits.iter_mut()
    {
        let Some(now) = text.clone() else { continue };
        let own_file = place.at.file_name().is_some_and(|n| {
            n == "exo_model_catalog.json"
                || place.at.starts_with(data_dir())
                || n.to_string_lossy()
                    .starts_with(config::EXO_CLAUDE_DESKTOP_PROFILE_ID)
        });
        let own_mode = app == "claude"
            && place
                .at
                .file_name()
                .is_some_and(|n| n == "claude_desktop_config.json");
        if own_file {
            *text = None;
        } else if own_mode {
            let mut doc = merge::parse_json(&now).map_err(|why| place.problem(&why))?;
            if doc.shift_remove("deploymentMode").is_some() {
                *text = Some(merge::write_json(&doc));
            }
        } else if strip::mentions_exo(&now)
            || place.format == Format::Var
            || matches!(app, "codebuddy" | "workbuddy" | "omp")
        {
            *text = strip::strip(app, place.format, &now).map_err(|why| place.problem(&why))?;
        }
    }
    Ok(())
}
