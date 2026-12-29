//! A saved, explicit list of models (not dependent on the in-memory probe
//! cache). Namespaced IDs keep same-named models and nested slugs distinct.
use crate::{anti_luna::blocked, config::ProxyConfig, proxy::AppState};
use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc};

pub fn usable(cfg: &ProxyConfig, pid: &str, model: &str) -> bool {
    !pid.is_empty()
        && !pid.contains('/')
        && !model.trim().is_empty()
        && !blocked(model, &cfg.blocked_models)
        && pid.len() + model.len() < 512
        && !pid
            .chars()
            .chain(model.chars())
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        && cfg.providers.get(pid).is_some_and(|e| {
            !e.base_url.trim().is_empty()
                && (e.keys.iter().any(|k| !k.trim().is_empty())
                    || cfg.sessions.slots(pid, e).is_some())
        })
}

/// Claude Code only lists models with "claude" in their ID, so it gets this form.
const CLAUDE_PREFIX: &str = "exo-claude/";

/// The provider and model of an ID. The provider may carry a thinking level, as in
/// `exo/provider@high/model`; `thinking` gives that one.
pub fn parse(id: &str) -> Option<(&str, &str)> {
    let (provider, model) = split(id)?;
    Some((without_level(provider).0, model))
}

pub fn thinking(id: &str) -> Option<&'static str> {
    without_level(split(id)?.0).1
}

fn split(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix("exo/")
        .or_else(|| id.strip_prefix(CLAUDE_PREFIX))?
        .split_once('/')
}

fn without_level(provider: &str) -> (&str, Option<&'static str>) {
    let level = provider
        .rsplit_once('@')
        .and_then(|(pid, name)| Some((pid, crate::thinking::level(name)?)));
    level.map_or((provider, None), |(pid, level)| (pid, Some(level)))
}

/// Whether two IDs mean the same model of the same provider, at any thinking level.
/// A chat that is still open keeps working after the level was changed.
pub fn same_model(a: &str, b: &str) -> bool {
    a == b || parse(a).is_some_and(|model| parse(b) == Some(model))
}

pub fn unavailable(id: &str) -> String {
    format!("Exo no longer offers the model \"{id}\" to this app. Pick another model, or add it again under Apps > App Settings.")
}

pub fn is_qualified(id: &str) -> bool {
    parse(id).is_some()
}

pub fn for_claude_code(id: &str) -> String {
    match split(id) {
        Some((provider, model)) => format!("{CLAUDE_PREFIX}{provider}/{model}"),
        None => id.to_string(),
    }
}

/// The ID as it is saved, whichever form the app used.
pub fn canonical(id: &str) -> Option<String> {
    split(id).map(|(provider, model)| format!("exo/{provider}/{model}"))
}

/// What a person sees in an app's model menu.
pub fn label(id: &str) -> String {
    match (parse(id), thinking(id)) {
        (Some((pid, model)), Some(level)) => format!("{model} ({pid}, {level})"),
        (Some((pid, model)), None) => format!("{model} ({pid})"),
        (None, _) => id.to_string(),
    }
}

/// The name an app shows for its connection to Exo.
pub fn connection_name(provider: String, models: &[String]) -> String {
    if models.iter().any(|m| is_qualified(m)) {
        "Exo Switch".to_string()
    } else {
        provider
    }
}

/// Models a person picked one by one are all written; a provider's whole catalog is cut.
pub fn write_limit(models: &[String], catalog_limit: usize) -> usize {
    if models.iter().any(|m| is_qualified(m)) {
        usize::MAX
    } else {
        catalog_limit
    }
}

/// Claude Code's own model list request, answered with its combined list.
pub fn claude_model_list(cfg: &ProxyConfig, ids: &[String]) -> Value {
    let data: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let (pid, model) = parse(id).filter(|(pid, model)| usable(cfg, pid, model))?;
            let name = &cfg.providers[pid].name;
            let level = thinking(id).map(|level| format!(", {level}")).unwrap_or_default();
            Some(json!({"type":"model","id":for_claude_code(id),
                "display_name":format!("{model} ({name}{level})"),"description":format!("Exo Switch: {name}")}))
        })
        .collect();
    json!({"data":data,"has_more":false})
}

/// One app's own models, for an app that asks Exo for them.
pub fn app_model_list(cfg: &ProxyConfig, ids: &[String]) -> Value {
    let data: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let (pid, _) = parse(id).filter(|(pid, model)| usable(cfg, pid, model))?;
            Some(json!({"object":"model","id":id,"name":label(id),"owned_by":cfg.providers[pid].name,"created":0}))
        })
        .collect();
    json!({"object":"list","data":data})
}

pub fn resolve<'a>(cfg: &ProxyConfig, id: &'a str) -> Option<(&'a str, &'a str)> {
    let (pid, model) = parse(id)?;
    let listed = cfg.aggregated_models.iter().any(|s| same_model(s, id))
        || crate::app_settings::is_listed(id);
    (listed && usable(cfg, pid, model)).then_some((pid, model))
}

pub fn selected(cfg: &ProxyConfig) -> impl Iterator<Item = &String> {
    cfg.aggregated_models
        .iter()
        .filter(|id| parse(id).is_some_and(|(pid, model)| usable(cfg, pid, model)))
}

pub fn model_list(cfg: &ProxyConfig) -> Value {
    let data: Vec<_> = selected(cfg)
        .map(|id| json!({"object":"model","id":id,"owned_by":parse(id).unwrap().0,"created":0}))
        .collect();
    json!({"object":"list","data":data})
}

#[derive(Deserialize, Default)]
pub struct Filters {
    providers: Option<String>,
    q: Option<String>,
}

pub async fn catalog(State(state): State<Arc<AppState>>, Query(q): Query<Filters>) -> Json<Value> {
    let cfg = state.config_snapshot();
    let providers = q
        .providers
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>();
    let needle = q.q.unwrap_or_default().trim().to_ascii_lowercase();
    let mut ids: BTreeSet<_> = selected(&cfg).cloned().collect();
    ids.extend(
        crate::app_settings::all_listed()
            .iter()
            .filter_map(|id| parse(id))
            .filter(|(pid, model)| usable(&cfg, pid, model))
            .map(|(pid, model)| format!("exo/{pid}/{model}")),
    );
    if let Ok(probes) = state.probe_states.lock() {
        for (pid, e) in &cfg.providers {
            let scanned = probes.get(pid).into_iter().flat_map(|p| p.models.iter());
            for model in scanned.chain([&e.default_model, &e.fallback_model]) {
                if usable(&cfg, pid, model) {
                    ids.insert(format!("exo/{pid}/{model}"));
                }
            }
        }
    }
    let models: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let (pid, model) = parse(id)?;
            let name = &cfg.providers[pid].name;
            if !providers.is_empty() && !providers.contains(pid) {
                return None;
            }
            if !id.to_lowercase().contains(&needle) && !name.to_lowercase().contains(&needle) {
                return None;
            }
            Some(json!({"id":id,"model":model,"provider_id":pid,"provider":name}))
        })
        .collect();
    Json(json!({"ok":true,"count":models.len(),"models":models,"selected":cfg.aggregated_models}))
}

pub async fn save(State(state): State<Arc<AppState>>, Json(ids): Json<Vec<String>>) -> Json<Value> {
    let result = state.update_config(|cfg| {
        if ids.len() > 2048
            || ids
                .iter()
                .any(|s| !parse(s).is_some_and(|(pid, m)| usable(cfg, pid, m)))
        {
            return Err("Choose up to 2,048 models from configured providers.");
        }
        let mut seen = BTreeSet::new();
        let mut next = cfg.clone();
        next.aggregated_models = ids
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
        crate::config::save_config(&next).map_err(|_| "Could not save the catalog.")?;
        *cfg = next;
        Ok(())
    });
    Json(match result {
        Ok(()) => json!({"ok":true}),
        Err(message) => json!({"ok":false,"message":message}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_models_are_stable_and_routes_are_exact() {
        let mut cfg: ProxyConfig = serde_json::from_value(json!({"providers":{
            "a":{"name":"A","base_url":"https://a.example","keys":["fixture"]},
            "b":{"name":"B","base_url":"https://b.example","keys":["fixture"]}
        },"aggregated_models":["exo/a/org/model","exo/b/org/model","exo/removed/model"]}))
        .unwrap();
        assert_eq!(model_list(&cfg)["data"].as_array().unwrap().len(), 2);
        assert_eq!(resolve(&cfg, "exo/b/org/model"), Some(("b", "org/model")));
        assert!(resolve(&cfg, "exo/b/other").is_none());
        cfg.providers.remove("b");
        assert!(resolve(&cfg, "exo/b/org/model").is_none());
        assert!(parse("org/model").is_none());
        // A level is part of the ID, and never of the provider or model.
        let id = "exo/a@xhigh/org/model@v2";
        assert_eq!(
            (parse(id), thinking(id)),
            (Some(("a", "org/model@v2")), Some("xhigh"))
        );
        assert_eq!(for_claude_code(id), "exo-claude/a@xhigh/org/model@v2");
        assert_eq!(canonical(&for_claude_code(id)).as_deref(), Some(id));
        assert_eq!(label(id), "org/model@v2 (a, xhigh)");
        assert_eq!(
            (parse("exo/a@home/m"), thinking("exo/a@home/m")),
            (Some(("a@home", "m")), None)
        );
        assert_eq!(
            resolve(&cfg, "exo/a@low/org/model"),
            Some(("a", "org/model"))
        );
        assert!(resolve(&cfg, "exo/a@low/other").is_none());
    }
}
