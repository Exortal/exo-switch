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

fn usable(cfg: &ProxyConfig, pid: &str, model: &str) -> bool {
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

pub fn parse(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix("exo/")?.split_once('/')
}

pub fn resolve<'a>(cfg: &ProxyConfig, id: &'a str) -> Option<(&'a str, &'a str)> {
    let (pid, model) = parse(id)?;
    (cfg.aggregated_models.iter().any(|s| s == id) && usable(cfg, pid, model))
        .then_some((pid, model))
}

pub fn selected(cfg: &ProxyConfig) -> impl Iterator<Item = &String> {
    cfg.aggregated_models
        .iter()
        .filter(|id| resolve(cfg, id).is_some())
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
    }
}
