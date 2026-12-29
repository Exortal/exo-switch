//! The providers and models each app offers. An app's list is one of its settings
//! files, so undo and removal cover it like the rest.

use super::merge::Format;
use super::{label, run, Place, APPS};
use crate::aggregation::{canonical, parse, usable};
use crate::config::{data_dir, ProxyConfig};
use crate::{harnesses, wiring};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};

/// Claude Desktop shows at most this many.
pub const MAX_MODELS: usize = 200;

type Lists = Arc<BTreeMap<&'static str, Vec<String>>>;
static LISTS: RwLock<Option<Lists>> = RwLock::new(None);

pub(super) fn place(app: &str) -> Place {
    Place {
        at: data_dir().join("app_models").join(if app == "codex" {
            format!("codex-{}.json", crate::config::codex_profile_id())
        } else {
            format!("{app}.json")
        }),
        format: Format::Json,
    }
}

pub(super) fn write(app: &str, ids: &[String]) -> Result<(), String> {
    let text = (!ids.is_empty()).then(|| format!("{}\n", json!({ "models": ids })));
    place(app).write(text.as_deref())
}

fn read(app: &str) -> Vec<String> {
    // Unit tests without their own profile must not see this PC's lists.
    #[cfg(test)]
    if std::env::var_os("EXO_TEST_PROFILE").is_none() {
        return Vec::new();
    }
    let text = place(app).read().ok().flatten().unwrap_or_default();
    let doc = super::merge::parse_json(&text).unwrap_or_default();
    doc.get("models")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

pub fn reload() {
    let lists: BTreeMap<_, _> = APPS
        .iter()
        .map(|(app, _)| (*app, read(app)))
        .filter(|(_, ids)| !ids.is_empty())
        .collect();
    *LISTS.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(lists));
}

fn lists() -> Lists {
    if let Some(lists) = LISTS.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return lists;
    }
    reload();
    LISTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// The app's list, with its default model first. Empty if it uses one provider.
pub fn models(app: &str) -> Vec<String> {
    lists().get(app).cloned().unwrap_or_default()
}

pub fn is_listed(id: &str) -> bool {
    lists()
        .values()
        .any(|ids| ids.iter().any(|m| crate::aggregation::same_model(m, id)))
}

/// Every app's models, so a saved choice shows up before its provider is scanned.
pub fn all_listed() -> Vec<String> {
    lists().values().flatten().cloned().collect()
}

fn check(app: &str, cfg: &ProxyConfig, ids: &[String]) -> Result<Vec<String>, String> {
    let name = label(app)?;
    if ids.is_empty() {
        return Err(format!(
            "Pick at least one model for {name}, or use Remove Exo."
        ));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        let (pid, model) = parse(id)
            .filter(|(pid, model)| usable(cfg, pid, model))
            .ok_or_else(|| {
                format!("{id} isn't available. Its provider needs an address and an API key.")
            })?;
        if app != "codex" {
            wiring::reject_session_only(cfg, pid, &cfg.providers[pid], name)?;
        }
        let id = canonical(id).unwrap_or_else(|| format!("exo/{pid}/{model}"));
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    if out.len() > MAX_MODELS {
        return Err(format!("Pick at most {MAX_MODELS} models for {name}."));
    }
    Ok(out)
}

/// Gives the app exactly these models, from any number of providers.
pub fn set(app: &str, cfg: &ProxyConfig, ids: &[String], restart: bool) -> Result<String, String> {
    let ids = check(app, cfg, ids)?;
    let name = label(app)?;
    let result = run(app, true, &ids, || {
        let pid = parse(&ids[0]).map(|(pid, _)| pid.to_string());
        wire(app, cfg, pid.as_deref(), None, &ids)?;
        let providers: HashSet<_> = ids
            .iter()
            .filter_map(|id| parse(id))
            .map(|(pid, _)| pid)
            .collect();
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        Ok(format!(
            "{name} now has {} from {}.",
            count(ids.len(), "model"),
            count(providers.len(), "provider")
        ))
    });
    wiring::after_wiring(app, restart, result)
}

pub(super) fn wire(
    app: &str,
    cfg: &ProxyConfig,
    pid: Option<&str>,
    model: Option<&str>,
    models: &[String],
) -> Result<String, String> {
    match app {
        "codex" => wiring::wire_codex(cfg, pid, true, model, models),
        "claude" => wiring::wire_claude_code(cfg, pid, model, models),
        "opencode" => wiring::wire_opencode(cfg, pid, model, models),
        "gemini" => wiring::wire_gemini_cli(cfg, pid, model, models),
        "deepseek" => wiring::wire_deepseek_harness(cfg, pid, model, models),
        "cli" => wiring::wire_cli_env(cfg, pid, model, models),
        _ => harnesses::wire_extra_harness(app, cfg, pid, model, models),
    }
}
