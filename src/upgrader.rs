use crate::anti_luna::is_luna_model;
use crate::config::{ProviderEntry, ProxyConfig};
use crate::probe::ProviderProbeState;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelUpgradeRule {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Comma-separated glob patterns (e.g. "claude-*-haiku*, claude-haiku-*"),
    /// exact model names, or "re:<regex>" for regular expressions.
    pub match_pattern: String,
    /// "auto:same-family", "auto", or an explicit model ID (e.g. "claude-opus-4-6").
    #[serde(default = "default_target_mode")]
    pub target_model: String,
    /// Empty = applies to all providers; otherwise scoped to a specific provider ID.
    #[serde(default)]
    pub provider_id: String,
    /// When true and an explicit target_model is known to be missing/failed on the active
    /// provider's scanned catalog, automatically falls back to the provider's best live model.
    #[serde(default = "default_true")]
    pub smart_fallback: bool,
}

fn default_target_mode() -> String {
    "auto:same-family".to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct UpgradeDecision {
    pub from: String,
    pub target: String,
    pub rule_id: String,
    pub rule_name: String,
    pub strategy: String,
}

fn rule_hits_map() -> &'static Mutex<HashMap<String, u64>> {
    static MAP: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn record_hit(rule_id: &str) {
    if rule_id.is_empty() {
        return;
    }
    if let Ok(mut map) = rule_hits_map().lock() {
        *map.entry(rule_id.to_string()).or_insert(0) += 1;
    }
}

pub fn hits_snapshot() -> HashMap<String, u64> {
    rule_hits_map()
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default()
}

/// Case-insensitive glob matcher supporting `*` (any chars) and `?` (single char).
fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Matches a model name against a comma/semicolon/newline-separated list of globs,
/// exact strings, or `re:<regex>` expressions.
pub fn matches_pattern(pattern_list: &str, model: &str) -> bool {
    let target = model.trim();
    if target.is_empty() {
        return false;
    }
    for raw_token in pattern_list.split(|c| c == ',' || c == ';' || c == '\n') {
        let tok = raw_token.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some(re_src) = tok.strip_prefix("re:").or_else(|| tok.strip_prefix("RE:")) {
            if let Ok(re) = Regex::new(&format!("(?i){}", re_src.trim())) {
                if re.is_match(target) {
                    return true;
                }
            }
        } else if tok.contains('*') || tok.contains('?') {
            if glob_match_ci(tok, target) {
                return true;
            }
        } else if tok.eq_ignore_ascii_case(target) {
            return true;
        }
    }
    false
}

pub fn model_family(model: &str) -> &'static str {
    let m = model.to_lowercase();
    if m.contains("claude") || m.contains("anthropic") {
        "claude"
    } else if m.contains("gemini") || m.contains("gemma") {
        "gemini"
    } else if m.contains("deepseek") {
        "deepseek"
    } else if m.contains("grok") {
        "grok"
    } else if m.contains("kimi") || m.contains("moonshot") {
        "kimi"
    } else if m.contains("minimax") || m.contains("abab") || m.contains("m2") {
        "minimax"
    } else if m.contains("qwen") {
        "qwen"
    } else if m.contains("glm") {
        "glm"
    } else if m.contains("gpt")
        || m.contains("codex")
        || m.contains("astra")
        || m.contains("sol")
        || m.contains("chatgpt")
        || m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4")
        || m.contains("/o1")
        || m.contains("/o3")
        || m.contains("/o4")
    {
        "gpt"
    } else {
        "other"
    }
}

fn is_chat_capable(id: &str) -> bool {
    let m = id.to_lowercase();
    if m.is_empty() || is_luna_model(&m) {
        return false;
    }
    const NON_CHAT: &[&str] = &[
        "embedding",
        "embed",
        "rerank",
        "tts",
        "whisper",
        "transcribe",
        "moderation",
        "dall-e",
        "imagen",
        "midjourney",
        "flux",
        "sora",
        "veo",
        "music",
        "audio-preview",
        "realtime",
        "babbage",
        "davinci",
    ];
    !NON_CHAT.iter().any(|k| m.contains(k))
}

fn is_weak_tier(id: &str) -> bool {
    let m = id.to_lowercase();
    const WEAK: &[&str] = &[
        "mini", "nano", "lite", "haiku", "flash", "spark", "small", "tiny", "fast", "instant",
    ];
    WEAK.iter().any(|k| m.contains(k))
}

fn flagship_score(id: &str, live_status: Option<&str>) -> i32 {
    if !is_chat_capable(id) {
        return -10_000;
    }
    let m = id.to_lowercase();
    let mut score: i32 = 100;

    // Live test status strongly guides selection
    match live_status {
        Some("ok") => score += 500,
        Some("ratelimit") => score += 350,
        Some("fail") | Some("error") | Some("auth401") | Some("netfail") | Some("mismatch") => {
            score -= 800
        }
        _ => score += 100,
    }

    // Tier bonuses
    if m.contains("opus") {
        score += 180;
    } else if m.contains("sonnet") {
        score += 140;
    }
    if m.contains("astra") {
        score += 180;
    }
    if m.contains("codex") {
        score += 130;
    }
    if m.contains("reasoner") || m.contains("r1") {
        score += 150;
    }
    if m.contains("pro") || m.contains("max") || m.contains("ultra") {
        score += 120;
    }
    if m.contains("gpt-6") || m.contains("claude-4-6") || m.contains("claude-opus-4-6") {
        score += 90;
    } else if m.contains("gpt-5") || m.contains("claude-4-5") || m.contains("v4") {
        score += 60;
    } else if m.contains("2.5") || m.contains("v3") {
        score += 35;
    }

    // Penalize weak / cheap tiers so auto-upgrader always climbs upward
    if is_weak_tier(&m) {
        score -= 220;
    }
    if m.contains("preview") || m.contains("exp") {
        score -= 10;
    }
    score
}

fn best_provider_model(
    entry: &ProviderEntry,
    probe: Option<&ProviderProbeState>,
    prefer_family: Option<&str>,
    exclude_model: &str,
) -> Option<String> {
    let mut candidates: Vec<(String, Option<&str>)> = Vec::new();
    if let Some(ps) = probe {
        for m in &ps.models {
            let st = ps.model_results.get(m).map(|r| r.state.as_str());
            candidates.push((m.clone(), st));
        }
    }
    for cfg_m in [entry.default_model.trim(), entry.fallback_model.trim()] {
        if !cfg_m.is_empty()
            && !candidates
                .iter()
                .any(|(x, _)| x.eq_ignore_ascii_case(cfg_m))
        {
            let st = probe.and_then(|ps| ps.model_results.get(cfg_m).map(|r| r.state.as_str()));
            candidates.push((cfg_m.to_string(), st));
        }
    }

    let pick_from = |list: &[(String, Option<&str>)]| -> Option<String> {
        list.iter()
            .filter(|(m, st)| {
                !m.eq_ignore_ascii_case(exclude_model)
                    && is_chat_capable(m)
                    && !matches!(
                        *st,
                        Some("fail")
                            | Some("error")
                            | Some("auth401")
                            | Some("netfail")
                            | Some("mismatch")
                    )
            })
            .max_by_key(|(m, st)| flagship_score(m, *st))
            .map(|(m, _)| m.clone())
    };

    if let Some(fam) = prefer_family {
        if fam != "other" {
            let fam_list: Vec<(String, Option<&str>)> = candidates
                .iter()
                .filter(|(m, _)| model_family(m) == fam && !is_weak_tier(m))
                .cloned()
                .collect();
            if let Some(best) = pick_from(&fam_list) {
                return Some(best);
            }
        }
    }

    // Fallback to configured default_model if it is valid and not weak/excluded
    let def_m = entry.default_model.trim();
    if !def_m.is_empty()
        && !def_m.eq_ignore_ascii_case(exclude_model)
        && is_chat_capable(def_m)
        && !is_weak_tier(def_m)
    {
        let st = probe.and_then(|ps| ps.model_results.get(def_m).map(|r| r.state.as_str()));
        if !matches!(
            st,
            Some("fail") | Some("error") | Some("auth401") | Some("netfail") | Some("mismatch")
        ) {
            return Some(def_m.to_string());
        }
    }

    pick_from(&candidates)
}

pub fn evaluate_upgrade(
    cfg: &ProxyConfig,
    pid: &str,
    entry: &ProviderEntry,
    probe: Option<&ProviderProbeState>,
    req_model: &str,
) -> Option<UpgradeDecision> {
    if !cfg.model_upgrader_enabled {
        return None;
    }
    evaluate_upgrade_with_rules(&cfg.model_upgrade_rules, pid, entry, probe, req_model)
}

pub fn evaluate_upgrade_with_rules(
    rules: &[ModelUpgradeRule],
    pid: &str,
    entry: &ProviderEntry,
    probe: Option<&ProviderProbeState>,
    req_model: &str,
) -> Option<UpgradeDecision> {
    let clean_req = req_model.trim();
    if clean_req.is_empty() || is_luna_model(clean_req) {
        return None;
    }

    let req_fam = model_family(clean_req);

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let scope = rule.provider_id.trim();
        if !scope.is_empty() && !scope.eq_ignore_ascii_case(pid) {
            continue;
        }
        if !matches_pattern(&rule.match_pattern, clean_req) {
            continue;
        }

        let raw_target = rule.target_model.trim();
        let (resolved, strategy) =
            if raw_target.is_empty() || raw_target.eq_ignore_ascii_case("auto:same-family") {
                let best = best_provider_model(entry, probe, Some(req_fam), clean_req)?;
                (best, "auto:same-family".to_string())
            } else if raw_target.eq_ignore_ascii_case("auto") {
                let best = best_provider_model(entry, probe, None, clean_req)?;
                (best, "auto".to_string())
            } else {
                if is_luna_model(raw_target) {
                    continue;
                }
                // Smart fallback: if provider has a scanned catalog and explicitly does NOT carry
                // or failed the target model, safely fall back to the provider's best live model.
                let target_unavailable = rule.smart_fallback
                    && probe.map_or(false, |ps| {
                        let failed = ps
                            .model_results
                            .get(raw_target)
                            .map(|r| {
                                matches!(
                                    r.state.as_str(),
                                    "fail" | "error" | "auth401" | "netfail" | "mismatch"
                                )
                            })
                            .unwrap_or(false);
                        let missing_from_scanned = !ps.models.is_empty()
                            && !ps.models.iter().any(|m| m.eq_ignore_ascii_case(raw_target));
                        failed || missing_from_scanned
                    });
                if target_unavailable {
                    let fallback = best_provider_model(entry, probe, Some(req_fam), clean_req)?;
                    (fallback, "smart-fallback".to_string())
                } else {
                    (raw_target.to_string(), "explicit".to_string())
                }
            };

        if resolved.is_empty()
            || is_luna_model(&resolved)
            || resolved.eq_ignore_ascii_case(clean_req)
        {
            continue;
        }

        let rule_name = if rule.name.trim().is_empty() {
            rule.match_pattern.trim().to_string()
        } else {
            rule.name.trim().to_string()
        };

        return Some(UpgradeDecision {
            from: clean_req.to_string(),
            target: resolved,
            rule_id: rule.id.clone(),
            rule_name,
            strategy,
        });
    }

    None
}

pub fn sanitize_rules(rules: Vec<ModelUpgradeRule>, cfg: &ProxyConfig) -> Vec<ModelUpgradeRule> {
    let mut out = Vec::new();
    let mut seen_ids = Vec::new();
    for (idx, mut r) in rules.into_iter().take(64).enumerate() {
        r.match_pattern = r.match_pattern.trim().to_string();
        if r.match_pattern.is_empty() {
            continue;
        }
        r.target_model = r.target_model.trim().to_string();
        if r.target_model.is_empty() {
            r.target_model = "auto:same-family".to_string();
        }
        if is_luna_model(&r.target_model) {
            continue;
        }
        r.name = r.name.trim().to_string();
        r.provider_id = r.provider_id.trim().to_string();
        if !r.provider_id.is_empty() && !cfg.providers.contains_key(&r.provider_id) {
            r.provider_id.clear();
        }
        r.id = r.id.trim().to_string();
        if r.id.is_empty() || seen_ids.contains(&r.id) {
            r.id = format!("rule-{}", idx + 1);
        }
        seen_ids.push(r.id.clone());
        out.push(r);
    }
    out
}
