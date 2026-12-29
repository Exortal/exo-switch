//! Tier 1 & Tier 2 engine modules for Exo Switch:
//! - Strict model-aware failover & per-provider circuit breaker
//! - Responses API <-> Chat Completions protocol translation bridge
//! - Persistent usage telemetry (JSON, zero SQLite overhead)
//! - On-demand provider balance lookup, multi-mirror speedtest, model identity spoof check
//! - Windows environment variable conflict scanner

use crate::anti_luna::{extract_model_from_value, is_luna_model};
use crate::config::{
    delete_user_env_var, get_user_env_var, normalize_base_url, trace_line, usage_stats_path,
    ProviderEntry, ProxyConfig,
};
use crate::probe::ProviderProbeState;
use crate::proxy::{apply_provider_headers, ModelUsageRecord};
use bytes::Bytes;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// 1. Per-Provider Circuit Breaker
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default)]
struct CircuitEntry {
    consecutive_failures: u32,
    open_until: f64,
    total_trips: u64,
    last_error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CircuitSnapshot {
    pub pid: String,
    pub open: bool,
    pub cooldown_remaining_secs: u64,
    pub consecutive_failures: u32,
    pub total_trips: u64,
    pub last_error: String,
}

#[derive(Default)]
pub struct CircuitBreaker {
    entries: Mutex<HashMap<String, CircuitEntry>>,
}

impl CircuitBreaker {
    pub fn is_open(&self, pid: &str) -> bool {
        let Ok(map) = self.entries.lock() else {
            return false;
        };
        if let Some(e) = map.get(pid) {
            e.open_until > now_secs()
        } else {
            false
        }
    }

    pub fn record_success(&self, pid: &str) {
        if let Ok(mut map) = self.entries.lock() {
            if let Some(e) = map.get_mut(pid) {
                e.consecutive_failures = 0;
                e.total_trips = 0;
                e.open_until = 0.0;
                e.last_error.clear();
            }
        }
    }

    /// Returns `true` if this failure tripped the circuit open.
    pub fn record_failure(
        &self,
        pid: &str,
        threshold: u32,
        cooldown_secs: u64,
        reason: &str,
    ) -> bool {
        let Ok(mut map) = self.entries.lock() else {
            return false;
        };
        let e = map.entry(pid.to_string()).or_default();
        e.consecutive_failures = e.consecutive_failures.saturating_add(1);
        e.last_error = reason.chars().take(120).collect();
        let thr = threshold.max(1);
        if e.consecutive_failures >= thr {
            e.total_trips = e.total_trips.saturating_add(1);
            let base_cd = cooldown_secs.clamp(10, 900);
            let mult: u64 = match e.total_trips {
                1 => 1,
                2 => 4,
                3 => 12,
                _ => 40,
            };
            let eff_cd = base_cd.saturating_mul(mult).min(3600);
            e.open_until = now_secs() + eff_cd as f64;
            e.consecutive_failures = 0;
            trace_line(&format!(
                "CIRCUIT_OPEN    | pid={:<11} | trip=#{} | cooldown={}s | reason={}",
                pid, e.total_trips, eff_cd, e.last_error
            ));
            return true;
        }
        false
    }

    pub fn reset_all(&self) {
        if let Ok(mut map) = self.entries.lock() {
            map.clear();
        }
    }

    pub fn snapshot(&self) -> Vec<CircuitSnapshot> {
        let Ok(map) = self.entries.lock() else {
            return Vec::new();
        };
        let now = now_secs();
        let mut out: Vec<CircuitSnapshot> = map
            .iter()
            .filter(|(_, e)| e.open_until > now || e.consecutive_failures > 0 || e.total_trips > 0)
            .map(|(pid, e)| {
                let rem = (e.open_until - now).max(0.0).ceil() as u64;
                CircuitSnapshot {
                    pid: pid.clone(),
                    open: e.open_until > now,
                    cooldown_remaining_secs: rem,
                    consecutive_failures: e.consecutive_failures,
                    total_trips: e.total_trips,
                    last_error: e.last_error.clone(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.pid.cmp(&b.pid));
        out
    }
}

// ---------------------------------------------------------------------------
// 2. Strict Model-Aware Failover Candidate Picker
// ---------------------------------------------------------------------------
fn norm_model_id(m: &str) -> String {
    let trimmed = m.trim().to_lowercase();
    trimmed
        .strip_suffix(":free")
        .unwrap_or(&trimmed)
        .to_string()
}

fn is_dead_probe_state(state: &str) -> bool {
    matches!(
        state,
        "offline" | "auth" | "error" | "empty" | "rate_limit" | "bad_key"
    )
}

pub fn provider_supports_model(
    entry: &ProviderEntry,
    probe: Option<&ProviderProbeState>,
    requested_model: &str,
    require_verified_live: bool,
) -> bool {
    let target = norm_model_id(requested_model);
    if require_verified_live {
        // In automatic failover mode, NEVER route to an untested or catalog-only provider.
        // The provider must be online/degraded AND have a verified "ok" live result for this model.
        let Some(pr) = probe else {
            return false;
        };
        if !matches!(pr.state.as_str(), "online" | "degraded") {
            return false;
        }
        if target.is_empty() {
            return pr.model_results.values().any(|r| r.state == "ok");
        }
        return pr
            .model_results
            .iter()
            .find(|(m, _)| norm_model_id(m) == target)
            .map(|(_, res)| res.state == "ok")
            .unwrap_or(false);
    }

    if let Some(pr) = probe {
        // Even in explicit failover_queue mode, never route to a known-dead provider
        if is_dead_probe_state(pr.state.as_str()) {
            return false;
        }
        if target.is_empty() {
            return true;
        }
        // If we have a live probe result for this exact model, only allow it if healthy ("ok")
        if let Some((_, res)) = pr
            .model_results
            .iter()
            .find(|(m, _)| norm_model_id(m) == target)
        {
            return res.state == "ok";
        }
        if pr.models.iter().any(|m| norm_model_id(m) == target) {
            return true;
        }
    }
    if target.is_empty() {
        return true;
    }
    if !entry.default_model.trim().is_empty() && norm_model_id(&entry.default_model) == target {
        return true;
    }
    false
}

/// Returns ordered list of provider IDs to try for this request.
/// When `cfg.strict_model_failover` is true, backup providers are ONLY included
/// if they carry the exact same requested model — preventing silent downgrades.
/// In automatic failover mode (`failover_queue` empty), backups MUST be verified live ("ok")
/// so dead or untested providers are never hit.
pub fn pick_failover_candidates(
    primary_pid: &str,
    requested_model: &str,
    cfg: &ProxyConfig,
    probe_states: &HashMap<String, ProviderProbeState>,
    breaker: &CircuitBreaker,
) -> Vec<String> {
    if !cfg.auto_failover {
        return vec![primary_pid.to_string()];
    }

    let explicit_queue = !cfg.failover_queue.is_empty();
    let require_verified_live = !explicit_queue;
    let target = norm_model_id(requested_model);

    let mut backups: Vec<String> = Vec::new();
    let ordered_pool: Vec<String> = if explicit_queue {
        cfg.failover_queue.clone()
    } else {
        let mut keys: Vec<String> = cfg.providers.keys().cloned().collect();
        keys.sort();
        keys
    };

    for bpid in ordered_pool {
        if bpid == primary_pid || backups.contains(&bpid) {
            continue;
        }
        let Some(entry) = cfg.providers.get(&bpid) else {
            continue;
        };
        if normalize_base_url(&entry.base_url).is_empty()
            || !entry.keys.iter().any(|k| !k.trim().is_empty())
        {
            continue;
        }
        if breaker.is_open(&bpid) {
            continue;
        }
        let pr_opt = probe_states.get(&bpid);
        if let Some(pr) = pr_opt {
            if is_dead_probe_state(pr.state.as_str()) {
                continue;
            }
        } else if require_verified_live {
            // Never auto-failover into an unprobed / unknown provider
            continue;
        }

        if cfg.strict_model_failover && !target.is_empty() {
            if !provider_supports_model(entry, pr_opt, requested_model, require_verified_live) {
                continue;
            }
        } else if require_verified_live {
            // Even when strict_model_failover is off, auto-failover requires a verified online provider
            let Some(pr) = pr_opt else {
                continue;
            };
            if !matches!(pr.state.as_str(), "online" | "degraded") {
                continue;
            }
            if !target.is_empty() {
                if let Some((_, res)) = pr
                    .model_results
                    .iter()
                    .find(|(m, _)| norm_model_id(m) == target)
                {
                    if res.state != "ok" {
                        continue;
                    }
                }
            }
            if !pr.model_results.values().any(|r| r.state == "ok") {
                continue;
            }
        } else if !target.is_empty() {
            if let Some(pr) = pr_opt {
                if let Some((_, res)) = pr
                    .model_results
                    .iter()
                    .find(|(m, _)| norm_model_id(m) == target)
                {
                    if res.state != "ok" {
                        continue;
                    }
                }
            }
        }
        backups.push(bpid);
    }

    let mut candidates = Vec::with_capacity(backups.len() + 1);
    if breaker.is_open(primary_pid) && !backups.is_empty() {
        // Primary circuit is tripped open and we have healthy same-model backup(s)
        candidates.extend(backups);
        candidates.push(primary_pid.to_string());
    } else {
        candidates.push(primary_pid.to_string());
        candidates.extend(backups);
    }
    candidates
}

// ---------------------------------------------------------------------------
// 4. Protocol Translation Bridge (/v1/responses <-> /v1/chat/completions)
// ---------------------------------------------------------------------------
fn flatten_content_to_text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                parts.push(s.to_string());
            } else if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                parts.push(t.to_string());
            }
        }
        return parts.join("\n");
    }
    String::new()
}

fn is_deepseek_reasoner(model: &str) -> bool {
    let ml = model.to_ascii_lowercase();
    ml.contains("deepseek") && (ml.contains("reasoner") || ml.contains("-r1"))
}

fn push_assistant_tool_call(
    messages: &mut Vec<Value>,
    call_id: &str,
    name: &str,
    args: &str,
    deepseek_reasoner: bool,
) {
    let tc = json!({
        "id": call_id,
        "type": "function",
        "function": { "name": name, "arguments": args }
    });
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(|v| v.as_str()) == Some("assistant") {
            if let Some(arr) = last.get_mut("tool_calls").and_then(|v| v.as_array_mut()) {
                arr.push(tc);
                return;
            }
            if let Some(obj) = last.as_object_mut() {
                obj.insert("tool_calls".into(), Value::Array(vec![tc]));
                if deepseek_reasoner && !obj.contains_key("reasoning_content") {
                    obj.insert("reasoning_content".into(), json!(""));
                }
                return;
            }
        }
    }
    let mut msg = serde_json::Map::new();
    msg.insert("role".into(), json!("assistant"));
    msg.insert("content".into(), Value::Null);
    msg.insert("tool_calls".into(), Value::Array(vec![tc]));
    if deepseek_reasoner {
        msg.insert("reasoning_content".into(), json!(""));
    }
    messages.push(Value::Object(msg));
}

/// Translates an OpenAI Responses API request payload into a standard Chat Completions payload.
pub fn responses_to_chat_completions(body: &[u8]) -> Option<Bytes> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let obj = parsed.as_object()?;
    let model = obj.get("model")?.as_str()?;
    let ds_reasoner = is_deepseek_reasoner(model);

    let mut messages: Vec<Value> = Vec::new();
    if let Some(instr) = obj.get("instructions").and_then(|v| v.as_str()) {
        if !instr.trim().is_empty() {
            messages.push(json!({ "role": "system", "content": instr }));
        }
    }

    if let Some(input) = obj.get("input") {
        if let Some(s) = input.as_str() {
            messages.push(json!({ "role": "user", "content": s }));
        } else if let Some(arr) = input.as_array() {
            for item in arr {
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match item_type {
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0");
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                        let args = item
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        push_assistant_tool_call(&mut messages, call_id, name, args, ds_reasoner);
                    }
                    "custom_tool_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_custom_0");
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("apply_patch");
                        let raw_in = item.get("input").and_then(|v| v.as_str()).unwrap_or("");
                        let args = serde_json::to_string(&json!({ "input": raw_in }))
                            .unwrap_or_else(|_| "{}".to_string());
                        push_assistant_tool_call(&mut messages, call_id, name, &args, ds_reasoner);
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0");
                        let out_str = item
                            .get("output")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                item.get("output")
                                    .map(|v| v.to_string())
                                    .unwrap_or_default()
                            });
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": out_str
                        }));
                    }
                    "reasoning" => {
                        // Skip OpenAI-only encrypted reasoning items when bridging to Chat Completions
                    }
                    _ => {
                        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                        let mapped_role = if role == "developer" { "system" } else { role };
                        if role == "user" {
                            if let Some(parts) = item["content"]
                                .as_array()
                                .filter(|parts| parts.iter().any(|p| p["type"] == "input_image"))
                            {
                                let parts: Vec<_> = parts
                                    .iter()
                                    .filter_map(|p| {
                                        if p["type"] == "input_image" {
                                            let mut image = json!({"url":p["image_url"].as_str()?});
                                            if let Some(detail) = p["detail"].as_str() {
                                                image["detail"] = json!(detail);
                                            }
                                            Some(json!({"type":"image_url","image_url":image}))
                                        } else {
                                            Some(json!({"type":"text","text":p["text"].as_str()?}))
                                        }
                                    })
                                    .collect();
                                messages.push(json!({"role":"user","content":parts}));
                                continue;
                            }
                        }
                        let text = item
                            .get("content")
                            .map(flatten_content_to_text)
                            .unwrap_or_default();
                        if !text.is_empty() {
                            if let Some(last) = messages.last_mut() {
                                if last.get("role").and_then(|v| v.as_str()) == Some(mapped_role)
                                    && last.get("tool_calls").is_none()
                                {
                                    if let Some(prev) = last.get("content").and_then(|v| v.as_str())
                                    {
                                        let merged = format!("{}\n\n{}", prev, text);
                                        if let Some(lo) = last.as_object_mut() {
                                            lo.insert("content".into(), json!(merged));
                                        }
                                        continue;
                                    }
                                }
                            }
                            messages.push(json!({ "role": mapped_role, "content": text }));
                        }
                    }
                }
            }
        }
    }

    if messages.is_empty() {
        messages.push(json!({ "role": "user", "content": "Hello" }));
    }

    let mut out = serde_json::Map::new();
    out.insert("model".into(), json!(model));
    out.insert("messages".into(), Value::Array(messages));
    let stream = obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    out.insert("stream".into(), json!(stream));
    if stream {
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    }
    if let Some(max_tok) = obj.get("max_output_tokens").and_then(|v| v.as_u64()) {
        out.insert("max_tokens".into(), json!(max_tok));
    }
    if !ds_reasoner {
        if let Some(temp) = obj.get("temperature") {
            out.insert("temperature".into(), temp.clone());
        }
        if let Some(top_p) = obj.get("top_p") {
            out.insert("top_p".into(), top_p.clone());
        }
    }
    if let Some(user) = obj.get("user") {
        out.insert("user".into(), user.clone());
    }
    if let Some(effort) = parsed
        .pointer("/reasoning/effort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("reasoning_effort".into(), json!(effort));
    }
    if let Some(format) = parsed.pointer("/text/format") {
        match format["type"].as_str() {
            Some("json_schema") => {
                let mut schema = format.as_object()?.clone();
                schema.remove("type");
                out.insert(
                    "response_format".into(),
                    json!({"type":"json_schema","json_schema":schema}),
                );
            }
            Some("json_object" | "text") => {
                out.insert("response_format".into(), format.clone());
            }
            _ => {}
        }
    }
    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        let mut chat_tools = Vec::new();
        for t in tools {
            let ttype = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ttype == "function" {
                if let Some(fobj) = t.get("function").and_then(|v| v.as_object()) {
                    let mut clean_f = fobj.clone();
                    clean_f.remove("strict");
                    chat_tools
                        .push(json!({ "type": "function", "function": Value::Object(clean_f) }));
                } else if let Some(name) = t.get("name").and_then(|v| v.as_str()) {
                    chat_tools.push(json!({
                        "type": "function",
                        "function": {
                            "name": name,
                            "description": t.get("description").cloned().unwrap_or(json!("")),
                            "parameters": t.get("parameters").cloned().unwrap_or(json!({"type": "object", "properties": {}}))
                        }
                    }));
                }
            } else if ttype == "custom" {
                if let Some(name) = t.get("name").and_then(|v| v.as_str()) {
                    let desc = t
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Custom tool accepting raw text input.");
                    chat_tools.push(json!({
                        "type": "function",
                        "function": {
                            "name": name,
                            "description": desc,
                            "parameters": {
                                "type": "object",
                                "properties": {
                                    "input": { "type": "string", "description": "Raw tool/patch input payload" }
                                },
                                "required": ["input"]
                            }
                        }
                    }));
                }
            }
        }
        if !chat_tools.is_empty() {
            out.insert("tools".into(), Value::Array(chat_tools));
            if let Some(choice) = obj.get("tool_choice") {
                if choice.is_string() {
                    out.insert("tool_choice".into(), choice.clone());
                } else if choice["type"] == "function" && choice["name"].is_string() {
                    out.insert(
                        "tool_choice".into(),
                        json!({"type":"function","function":{"name":choice["name"]}}),
                    );
                }
            }
            if let Some(parallel) = obj.get("parallel_tool_calls").and_then(Value::as_bool) {
                out.insert("parallel_tool_calls".into(), json!(parallel));
            }
        }
    }

    serde_json::to_vec(&Value::Object(out))
        .ok()
        .map(Bytes::from)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

impl TokenUsage {
    #[inline]
    pub fn merge_max(&mut self, other: TokenUsage) {
        if other.input > self.input {
            self.input = other.input;
        }
        if other.output > self.output {
            self.output = other.output;
        }
        if other.cached > self.cached {
            self.cached = other.cached;
        }
    }
}

/// Extracts input, output, and cached tokens from OpenAI Responses, Chat Completions, or Anthropic JSON.
pub fn extract_usage_tokens_full(val: &Value) -> TokenUsage {
    let usage = val
        .get("usage")
        .or_else(|| val.get("response").and_then(|r| r.get("usage")))
        .or_else(|| val.get("message").and_then(|m| m.get("usage")));
    let Some(u) = usage else {
        return TokenUsage::default();
    };
    let input = u
        .get("input_tokens")
        .or_else(|| u.get("prompt_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output = u
        .get("output_tokens")
        .or_else(|| u.get("completion_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cached = u
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .or_else(|| {
            u.get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
        })
        .or_else(|| u.get("cache_read_input_tokens"))
        .or_else(|| u.get("cached_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    TokenUsage {
        input,
        output,
        cached,
    }
}

/// Extracts (input_tokens, output_tokens) from either Responses or Chat Completions JSON.
pub fn extract_usage_tokens(val: &Value) -> (u64, u64) {
    let t = extract_usage_tokens_full(val);
    (t.input, t.output)
}

/// Rock-solid token extractor for a complete reassembled SSE line (handles both JSON and fallback regex).
pub fn extract_tokens_from_sse_line(line: &str, acc: &mut TokenUsage) {
    if !line.contains("tokens") {
        return;
    }
    let trimmed = line.trim();
    let payload = trimmed
        .strip_prefix("data:")
        .map(|s| s.trim())
        .unwrap_or(trimmed);
    if payload.is_empty() || payload == "[DONE]" {
        return;
    }
    if let Ok(v) = serde_json::from_str::<Value>(payload) {
        let t = extract_usage_tokens_full(&v);
        if t.input > 0 || t.output > 0 || t.cached > 0 {
            acc.merge_max(t);
            return;
        }
    }
    // Fast regex fallback for non-standard or partially wrapped relay frames
    static IN_RE: OnceLock<Regex> = OnceLock::new();
    static OUT_RE: OnceLock<Regex> = OnceLock::new();
    static CACHE_RE: OnceLock<Regex> = OnceLock::new();
    let in_re = IN_RE
        .get_or_init(|| Regex::new(r#""(?:input_tokens|prompt_tokens)"\s*:\s*(\d+)"#).unwrap());
    let out_re = OUT_RE.get_or_init(|| {
        Regex::new(r#""(?:output_tokens|completion_tokens)"\s*:\s*(\d+)"#).unwrap()
    });
    let cache_re = CACHE_RE.get_or_init(|| {
        Regex::new(r#""(?:cached_tokens|cache_read_input_tokens)"\s*:\s*(\d+)"#).unwrap()
    });
    let mut parsed = TokenUsage::default();
    if let Some(c) = in_re.captures(payload).and_then(|c| c.get(1)) {
        parsed.input = c.as_str().parse().unwrap_or(0);
    }
    if let Some(c) = out_re.captures(payload).and_then(|c| c.get(1)) {
        parsed.output = c.as_str().parse().unwrap_or(0);
    }
    if let Some(c) = cache_re.captures(payload).and_then(|c| c.get(1)) {
        parsed.cached = c.as_str().parse().unwrap_or(0);
    }
    acc.merge_max(parsed);
}

/// Converts a non-streaming Chat Completions JSON response into an OpenAI Responses API JSON object.
pub fn chat_json_to_responses_json(chat_val: &Value, requested_model: &str) -> Value {
    let resp_id = chat_val
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| format!("resp_{}", s.trim_start_matches("chatcmpl-")))
        .unwrap_or_else(|| format!("resp_{}", uuid::Uuid::new_v4().simple()));
    let model = chat_val
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(requested_model);
    let (inp, out_tok) = extract_usage_tokens(chat_val);

    let mut output_items: Vec<Value> = Vec::new();
    let msg = chat_val
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|c| c.get("message"));

    if let Some(m) = msg {
        if let Some(content) = m.get("content").and_then(|v| v.as_str()) {
            if !content.is_empty() {
                output_items.push(json!({
                    "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": content, "annotations": [] }]
                }));
            }
        }
        if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                let cid = tc.get("id").and_then(|v| v.as_str()).unwrap_or("call_0");
                let fname = tc
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool");
                let fargs = tc
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                output_items.push(json!({
                    "id": format!("fc_{}", cid),
                    "type": "function_call",
                    "status": "completed",
                    "call_id": cid,
                    "name": fname,
                    "arguments": fargs
                }));
            }
        }
    }

    json!({
        "id": resp_id,
        "object": "response",
        "status": "completed",
        "model": model,
        "output": output_items,
        "usage": {
            "input_tokens": inp,
            "output_tokens": out_tok,
            "total_tokens": inp + out_tok
        }
    })
}

/// Stateful converter from Chat Completions SSE lines to OpenAI Responses API SSE bytes.
pub struct ChatToResponsesSse {
    pub resp_id: String,
    pub msg_id: String,
    pub model: String,
    pub started: bool,
    pub msg_added: bool,
    pub completed: bool,
    pub full_text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_calls: HashMap<usize, (String, String, String)>,
    finish_reason: String,
}

impl ChatToResponsesSse {
    pub fn new(requested_model: &str) -> Self {
        let uid = uuid::Uuid::new_v4().simple().to_string();
        Self {
            resp_id: format!("resp_{}", &uid[..16]),
            msg_id: format!("msg_{}", &uid[16..]),
            model: requested_model.to_string(),
            started: false,
            msg_added: false,
            completed: false,
            full_text: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            tool_calls: HashMap::new(),
            finish_reason: String::new(),
        }
    }

    fn fmt_sse(event: &str, payload: &Value) -> String {
        format!("event: {}\ndata: {}\n\n", event, payload)
    }

    pub fn push_line(&mut self, line: &str) -> Vec<u8> {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            return Vec::new();
        };
        let payload = data.trim();
        if payload.is_empty() {
            return Vec::new();
        }
        if payload == "[DONE]" {
            return self.finish();
        }
        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            return Vec::new();
        };
        if let Some(e) = val.get("error").filter(|e| !e.is_null()) {
            let why = e
                .get("message")
                .and_then(|m| m.as_str())
                .or(e.as_str())
                .unwrap_or("The provider reported an error.")
                .to_string();
            return self.fail(&why);
        }
        if let Some(r) = val["choices"][0]["finish_reason"].as_str() {
            self.finish_reason = r.to_string();
        }
        if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
            if !m.trim().is_empty() {
                self.model = m.trim().to_string();
            }
        }
        let (inp, out_t) = extract_usage_tokens(&val);
        if inp > 0 {
            self.input_tokens = inp;
        }
        if out_t > 0 {
            self.output_tokens = out_t;
        }

        let mut out = String::new();
        if !self.started {
            self.started = true;
            out.push_str(&Self::fmt_sse(
                "response.created",
                &json!({
                    "type": "response.created",
                    "response": {
                        "id": self.resp_id,
                        "object": "response",
                        "status": "in_progress",
                        "model": self.model,
                        "output": []
                    }
                }),
            ));
        }

        if let Some(delta) = val
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|c| c.get("delta"))
        {
            if let Some(txt) = delta.get("content").and_then(|v| v.as_str()) {
                if !txt.is_empty() {
                    if !self.msg_added {
                        self.msg_added = true;
                        out.push_str(&Self::fmt_sse(
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "output_index": 0,
                                "item": {
                                    "id": self.msg_id,
                                    "type": "message",
                                    "status": "in_progress",
                                    "role": "assistant",
                                    "content": []
                                }
                            }),
                        ));
                    }
                    self.full_text.push_str(txt);
                    out.push_str(&Self::fmt_sse(
                        "response.output_text.delta",
                        &json!({
                            "type": "response.output_text.delta",
                            "item_id": self.msg_id,
                            "output_index": 0,
                            "content_index": 0,
                            "delta": txt
                        }),
                    ));
                }
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let fresh = !self.tool_calls.contains_key(&idx);
                    let resp = &self.resp_id;
                    // Without an id from the provider, one that no other answer uses.
                    let entry = self.tool_calls.entry(idx).or_insert_with(|| {
                        (
                            format!("call_{}_{}", &resp[5..], idx),
                            String::new(),
                            String::new(),
                        )
                    });
                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(f) = tc.get("function") {
                        if let Some(name) = f.get("name").and_then(|v| v.as_str()) {
                            entry.1.push_str(name);
                        }
                        if fresh {
                            out.push_str(&Self::fmt_sse(
                                "response.output_item.added",
                                &json!({
                                    "type": "response.output_item.added",
                                    "output_index": idx + 1,
                                    "item": { "id": format!("fc_{}", entry.0), "type": "function_call", "status": "in_progress", "call_id": entry.0, "name": entry.1, "arguments": "" }
                                }),
                            ));
                        }
                        if let Some(args) = f
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .filter(|a| !a.is_empty())
                        {
                            entry.2.push_str(args);
                            out.push_str(&Self::fmt_sse(
                                "response.function_call_arguments.delta",
                                &json!({
                                    "type": "response.function_call_arguments.delta",
                                    "item_id": format!("fc_{}", entry.0),
                                    "output_index": idx + 1,
                                    "delta": args
                                }),
                            ));
                        }
                    }
                }
            }
        }
        out.into_bytes()
    }

    /// Ends the answer as failed, so the tool tries again and does not take half
    /// an answer for a whole one.
    pub fn fail(&mut self, why: &str) -> Vec<u8> {
        if self.completed {
            return Vec::new();
        }
        self.completed = true;
        failed_response(&self.resp_id, &self.model, why)
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.completed {
            return Vec::new();
        }
        let whole =
            |args: &str| args.trim().is_empty() || serde_json::from_str::<Value>(args).is_ok();
        if self.finish_reason.is_empty() && self.tool_calls.values().any(|t| !whole(&t.2)) {
            return self.fail("The provider's answer stopped in the middle of a tool call.");
        }
        self.completed = true;
        let mut out = String::new();
        let mut output_items: Vec<Value> = Vec::new();
        // Tools read finished items from `output_item.done`, not from the list at the end.
        let mut done = |out: &mut String, index: usize, item: Value| {
            out.push_str(&Self::fmt_sse("response.output_item.done", &json!({ "type": "response.output_item.done", "output_index": index, "item": item })));
            output_items.push(item);
        };
        if !self.full_text.is_empty() {
            out.push_str(&Self::fmt_sse(
                "response.output_text.done",
                &json!({ "type": "response.output_text.done", "item_id": self.msg_id, "output_index": 0, "content_index": 0, "text": self.full_text }),
            ));
            done(
                &mut out,
                0,
                json!({
                    "id": self.msg_id,
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": self.full_text, "annotations": [] }]
                }),
            );
        }
        let mut tc_keys: Vec<usize> = self.tool_calls.keys().copied().collect();
        tc_keys.sort();
        for idx in tc_keys {
            if let Some((cid, name, args)) = self.tool_calls.get(&idx) {
                let args = if args.trim().is_empty() {
                    "{}"
                } else {
                    args.as_str()
                };
                done(
                    &mut out,
                    idx + 1,
                    json!({
                        "id": format!("fc_{}", cid),
                        "type": "function_call",
                        "status": "completed",
                        "call_id": cid,
                        "name": name,
                        "arguments": args
                    }),
                );
            }
        }
        let short = self.finish_reason == "length";
        let kind = if short {
            "response.incomplete"
        } else {
            "response.completed"
        };
        let mut ev = json!({
            "type": kind,
            "response": {
                "id": self.resp_id,
                "object": "response",
                "status": if short { "incomplete" } else { "completed" },
                "model": self.model,
                "output": output_items,
                "usage": {
                    "input_tokens": self.input_tokens,
                    "output_tokens": self.output_tokens,
                    "total_tokens": self.input_tokens + self.output_tokens
                }
            }
        });
        if short {
            ev["response"]["incomplete_details"] = json!({ "reason": "max_output_tokens" });
        }
        out.push_str(&Self::fmt_sse(kind, &ev));
        out.push_str("data: [DONE]\n\n");
        out.into_bytes()
    }
}

fn failed_response(id: &str, model: &str, why: &str) -> Vec<u8> {
    let ev = json!({
        "type": "response.failed",
        "response": { "id": id, "object": "response", "status": "failed", "model": model, "output": [], "error": { "code": "server_error", "message": why } }
    });
    format!("event: response.failed\ndata: {ev}\n\n").into_bytes()
}

// ---------------------------------------------------------------------------
// 5. Persistent Usage Telemetry (Lightweight JSON, Debounced Flush)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DailyTokenBucket {
    pub date: String, // "YYYY-MM-DD"
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedUsageStats {
    #[serde(default)]
    pub total_requests: u64,
    #[serde(default)]
    pub total_actual_calls: u64,
    #[serde(default)]
    pub failed_requests: u64,
    #[serde(default)]
    pub luna_blocks: u64,
    #[serde(default)]
    pub secrets_redacted: u64,
    #[serde(default)]
    pub total_input_tokens: u64,
    #[serde(default)]
    pub total_output_tokens: u64,
    #[serde(default)]
    pub total_cached_tokens: u64,
    #[serde(default)]
    pub model_usage: Vec<ModelUsageRecord>,
    #[serde(default)]
    pub daily_buckets: Vec<DailyTokenBucket>,
}

// ── Native Anthropic /v1/messages <-> OpenAI Responses API Bridge ────────────

fn push_anthropic_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(|v| v.as_str()) == Some(role) {
            if let Some(arr) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                arr.push(block);
                return;
            }
        }
    }
    messages.push(json!({ "role": role, "content": [block] }));
}

fn anthropic_content_part(part: &Value) -> Option<Value> {
    match part["type"].as_str()? {
        "input_text" | "output_text" | "text" => {
            Some(json!({"type":"text","text":part["text"].as_str()?}))
        }
        "input_image" | "input_file" => {
            let image = part["type"] == "input_image";
            let url = if image {
                part["image_url"].as_str()?
            } else {
                part["file_data"]
                    .as_str()
                    .or_else(|| part["file_url"].as_str())?
            };
            let source = if let Some((mime, bytes)) = crate::wire::split_data_url(url) {
                json!({"type":"base64","media_type":mime,"data":bytes})
            } else if url.starts_with("https://") || url.starts_with("http://") {
                json!({"type":"url","url":url})
            } else {
                return None;
            };
            Some(json!({"type":if image { "image" } else { "document" }, "source":source}))
        }
        _ => None,
    }
}

pub fn responses_to_anthropic_messages(body: &[u8]) -> Option<Bytes> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let obj = parsed.as_object()?;
    let model = obj.get("model")?.as_str()?;

    let mut system_parts: Vec<String> = Vec::new();
    if let Some(instr) = obj.get("instructions").and_then(|v| v.as_str()) {
        if !instr.trim().is_empty() {
            system_parts.push(instr.to_string());
        }
    }

    let mut messages: Vec<Value> = Vec::new();
    if let Some(input) = obj.get("input") {
        if let Some(s) = input.as_str() {
            if !s.is_empty() {
                push_anthropic_block(&mut messages, "user", json!({ "type": "text", "text": s }));
            }
        } else if let Some(arr) = input.as_array() {
            for item in arr {
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match item_type {
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("toolu_0");
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                        let args_str = item
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        let input_val: Value = serde_json::from_str(args_str)
                            .unwrap_or_else(|_| json!({ "raw": args_str }));
                        push_anthropic_block(
                            &mut messages,
                            "assistant",
                            json!({ "type": "tool_use", "id": call_id, "name": name, "input": input_val }),
                        );
                    }
                    "custom_tool_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("toolu_custom_0");
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("apply_patch");
                        let raw_in = item.get("input").and_then(|v| v.as_str()).unwrap_or("");
                        push_anthropic_block(
                            &mut messages,
                            "assistant",
                            json!({ "type": "tool_use", "id": call_id, "name": name, "input": { "input": raw_in } }),
                        );
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("toolu_0");
                        let output = &item["output"];
                        let content = match output.as_array() {
                            Some(parts) => Value::Array(
                                parts.iter().filter_map(anthropic_content_part).collect(),
                            ),
                            None => output.clone(),
                        };
                        push_anthropic_block(
                            &mut messages,
                            "user",
                            json!({ "type": "tool_result", "tool_use_id": call_id, "content": content }),
                        );
                    }
                    "reasoning" => {}
                    _ => {
                        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                        if role == "user" {
                            if let Some(parts) = item["content"].as_array() {
                                for block in parts.iter().filter_map(anthropic_content_part) {
                                    push_anthropic_block(&mut messages, role, block);
                                }
                                continue;
                            }
                        }
                        let text = item
                            .get("content")
                            .map(flatten_content_to_text)
                            .unwrap_or_default();
                        if text.is_empty() {
                            continue;
                        }
                        if role == "system" || role == "developer" {
                            system_parts.push(text);
                        } else {
                            let anth_role = if role == "assistant" {
                                "assistant"
                            } else {
                                "user"
                            };
                            push_anthropic_block(
                                &mut messages,
                                anth_role,
                                json!({ "type": "text", "text": text }),
                            );
                        }
                    }
                }
            }
        }
    }

    if messages.is_empty() {
        messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": "Hello" }] }));
    } else if messages[0].get("role").and_then(|v| v.as_str()) != Some("user") {
        messages.insert(
            0,
            json!({ "role": "user", "content": [{ "type": "text", "text": "Continue." }] }),
        );
    }

    let mut out = serde_json::Map::new();
    out.insert("model".into(), json!(model));
    let max_tok = obj
        .get("max_output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(8192)
        .clamp(256, 64000);
    out.insert("max_tokens".into(), json!(max_tok));
    let stream = obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    out.insert("stream".into(), json!(stream));
    let model_low = model.to_ascii_lowercase();
    let is_adaptive_claude = model_low.contains("claude")
        && (model_low.contains("-4-6")
            || model_low.contains("-4.6")
            || model_low.contains("-5-")
            || model_low.contains("-5.")
            || model_low.ends_with("-5"));
    let mut thinking_on = false;
    if let Some(effort_raw) = obj
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(|v| v.as_str())
    {
        let effort = effort_raw.trim().to_ascii_lowercase();
        if is_adaptive_claude && !effort.is_empty() {
            // Claude 4.6 / 5.x (including 5.6) prefer adaptive thinking; map "none"
            // to adaptive "low" instead of `thinking: disabled` so strict relays
            // and 5.6 models don't reject the request.
            let mapped = match effort.as_str() {
                "none" | "minimal" | "low" => "low",
                "high" => "high",
                "xhigh" | "max" => "max",
                _ => "medium",
            };
            out.insert("thinking".into(), json!({ "type": "adaptive" }));
            out.insert("output_config".into(), json!({ "effort": mapped }));
            thinking_on = true;
        }
    }
    if !thinking_on {
        if let Some(temp) = obj.get("temperature") {
            out.insert("temperature".into(), temp.clone());
        }
        if let Some(top_p) = obj.get("top_p") {
            out.insert("top_p".into(), top_p.clone());
        }
    }
    if let Some(user_id) = obj
        .get("metadata")
        .and_then(|metadata| metadata.get("user_id"))
        .or_else(|| obj.get("user"))
        .and_then(Value::as_str)
    {
        out.insert("metadata".into(), json!({"user_id": user_id}));
    }

    if !system_parts.is_empty() {
        let sys_joined = system_parts.join("\n\n");
        out.insert(
            "system".into(),
            json!([{
                "type": "text",
                "text": sys_joined,
                "cache_control": { "type": "ephemeral" }
            }]),
        );
    }

    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        let mut anth_tools: Vec<Value> = Vec::new();
        for t in tools {
            let ttype = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ttype == "function" {
                let (name, desc, schema) = if let Some(fobj) = t.get("function") {
                    (
                        fobj.get("name").and_then(|v| v.as_str()),
                        fobj.get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or(""),
                        fobj.get("parameters")
                            .cloned()
                            .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                    )
                } else {
                    (
                        t.get("name").and_then(|v| v.as_str()),
                        t.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                        t.get("parameters")
                            .cloned()
                            .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                    )
                };
                if let Some(n) = name {
                    anth_tools.push(json!({
                        "name": n,
                        "description": desc,
                        "input_schema": schema
                    }));
                }
            } else if ttype == "custom" {
                if let Some(n) = t.get("name").and_then(|v| v.as_str()) {
                    let desc = t
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Custom tool accepting raw text input.");
                    anth_tools.push(json!({
                        "name": n,
                        "description": desc,
                        "input_schema": {
                            "type": "object",
                            "properties": {
                                "input": { "type": "string", "description": "Raw tool/patch input payload" }
                            },
                            "required": ["input"]
                        }
                    }));
                }
            }
        }
        if let Some(last_tool) = anth_tools.last_mut().and_then(|v| v.as_object_mut()) {
            last_tool.insert("cache_control".into(), json!({ "type": "ephemeral" }));
        }
        if !anth_tools.is_empty() {
            out.insert("tools".into(), Value::Array(anth_tools));
            let mut choice = match obj.get("tool_choice") {
                Some(Value::String(mode)) if mode == "required" => json!({"type":"any"}),
                Some(Value::String(mode)) if mode == "none" || mode == "auto" => {
                    json!({"type":mode})
                }
                Some(c) if c["type"] == "function" && c["name"].is_string() => {
                    json!({"type":"tool","name":c["name"]})
                }
                _ => Value::Null,
            };
            if let Some(parallel) = obj.get("parallel_tool_calls").and_then(Value::as_bool) {
                if choice.is_null() {
                    choice = json!({"type":"auto"});
                }
                if choice["type"] != "none" {
                    choice["disable_parallel_tool_use"] = json!(!parallel);
                }
            }
            if !choice.is_null() {
                out.insert("tool_choice".into(), choice);
            }
        }
    }

    if parsed.pointer("/text/format/type").and_then(Value::as_str) == Some("json_schema") {
        if let Some(schema) = parsed
            .pointer("/text/format/schema")
            .filter(|s| s.is_object())
        {
            out.entry("output_config").or_insert_with(|| json!({}))["format"] =
                json!({"type":"json_schema","schema":schema});
        }
    }
    out.insert("messages".into(), Value::Array(messages));
    serde_json::to_vec(&Value::Object(out))
        .ok()
        .map(Bytes::from)
}

pub fn anthropic_json_to_responses_json(anth_val: &Value, requested_model: &str) -> Value {
    let id = anth_val
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| format!("resp_{}", s))
        .unwrap_or_else(|| format!("resp_anth_{}", now_secs() as u64));
    let model = anth_val
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(requested_model)
        .to_string();

    let mut output_items: Vec<Value> = Vec::new();
    let mut text_parts: Vec<String> = Vec::new();
    if let Some(blocks) = anth_val.get("content").and_then(|v| v.as_array()) {
        for b in blocks {
            match b.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "text" => {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        text_parts.push(t.to_string());
                    }
                }
                "tool_use" => {
                    let call_id = b.get("id").and_then(|v| v.as_str()).unwrap_or("call_0");
                    let name = b.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                    let args = b
                        .get("input")
                        .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string()))
                        .unwrap_or_else(|| "{}".to_string());
                    output_items.push(json!({
                        "type": "function_call",
                        "id": format!("fc_{}", call_id),
                        "call_id": call_id,
                        "name": name,
                        "arguments": args,
                        "status": "completed"
                    }));
                }
                _ => {}
            }
        }
    }

    let joined_text = text_parts.join("");
    if !joined_text.is_empty() || output_items.is_empty() {
        output_items.insert(
            0,
            json!({
                "type": "message",
                "id": format!("msg_{}", id),
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": joined_text, "annotations": [] }]
            }),
        );
    }

    let u = extract_usage_tokens_full(anth_val);
    let mut resp = json!({
        "id": id,
        "object": "response",
        "created_at": now_secs() as u64,
        "status": "completed",
        "model": model,
        "output": output_items,
        "output_text": joined_text,
        "usage": {
            "input_tokens": u.input,
            "output_tokens": u.output,
            "total_tokens": u.input + u.output,
            "input_tokens_details": { "cached_tokens": u.cached }
        }
    });
    if let Some(obj) = resp.as_object_mut() {
        obj.insert("error".into(), Value::Null);
    }
    resp
}

pub struct AnthropicToResponsesSse {
    pub resp_id: String,
    pub msg_id: String,
    pub model: String,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    started: bool,
    text_open: bool,
    full_text: String,
    active_tools: HashMap<usize, (String, String, String)>, // block_idx -> (call_id, name, args)
    finished: bool,
    stop_reason: String,
}

impl AnthropicToResponsesSse {
    pub fn new(requested_model: &str) -> Self {
        let ts = uuid::Uuid::new_v4().simple().to_string();
        Self {
            resp_id: format!("resp_anth_{}", ts),
            msg_id: format!("msg_anth_{}", ts),
            model: requested_model.to_string(),
            input_tokens: 0,
            cached_tokens: 0,
            output_tokens: 0,
            started: false,
            text_open: false,
            full_text: String::new(),
            active_tools: HashMap::new(),
            finished: false,
            stop_reason: String::new(),
        }
    }

    fn fmt_sse(event: &str, payload: &Value) -> String {
        format!("event: {}\ndata: {}\n\n", event, payload)
    }

    fn ensure_started(&mut self, out: &mut String) {
        if !self.started {
            self.started = true;
            out.push_str(&Self::fmt_sse(
                "response.created",
                &json!({
                    "type": "response.created",
                    "response": {
                        "id": self.resp_id,
                        "object": "response",
                        "created_at": now_secs() as u64,
                        "status": "in_progress",
                        "model": self.model,
                        "output": []
                    }
                }),
            ));
        }
    }

    pub fn push_line(&mut self, line: &str) -> Vec<u8> {
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            return Vec::new();
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Vec::new();
        }
        let Ok(val) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };

        let mut out = String::new();
        let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ev_type {
            "message_start" => {
                if let Some(msg) = val.get("message") {
                    if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                        if !m.trim().is_empty() {
                            self.model = m.to_string();
                        }
                    }
                    if let Some(u) = msg.get("usage") {
                        let base_in = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                        let cache_read = u
                            .get("cache_read_input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let cache_create = u
                            .get("cache_creation_input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        self.cached_tokens = self.cached_tokens.max(cache_read);
                        self.input_tokens =
                            self.input_tokens.max(base_in + cache_read + cache_create);
                        if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
                            self.output_tokens = self.output_tokens.max(o);
                        }
                    }
                }
                self.ensure_started(&mut out);
            }
            "content_block_start" => {
                self.ensure_started(&mut out);
                let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if let Some(cb) = val.get("content_block") {
                    match cb.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "text" => {
                            if !self.text_open {
                                self.text_open = true;
                                out.push_str(&Self::fmt_sse(
                                    "response.output_item.added",
                                    &json!({
                                        "type": "response.output_item.added",
                                        "output_index": 0,
                                        "item": {
                                            "type": "message",
                                            "id": self.msg_id,
                                            "status": "in_progress",
                                            "role": "assistant",
                                            "content": []
                                        }
                                    }),
                                ));
                                out.push_str(&Self::fmt_sse(
                                    "response.content_part.added",
                                    &json!({
                                        "type": "response.content_part.added",
                                        "item_id": self.msg_id,
                                        "output_index": 0,
                                        "content_index": 0,
                                        "part": { "type": "output_text", "text": "", "annotations": [] }
                                    }),
                                ));
                            }
                        }
                        "tool_use" => {
                            let call_id = cb
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("call_0")
                                .to_string();
                            let name = cb
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool")
                                .to_string();
                            let out_idx = idx + 1;
                            out.push_str(&Self::fmt_sse(
                                "response.output_item.added",
                                &json!({
                                    "type": "response.output_item.added",
                                    "output_index": out_idx,
                                    "item": {
                                        "type": "function_call",
                                        "id": format!("fc_{}", call_id),
                                        "call_id": call_id,
                                        "name": name,
                                        "arguments": "",
                                        "status": "in_progress"
                                    }
                                }),
                            ));
                            self.active_tools
                                .insert(idx, (call_id, name, String::new()));
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                self.ensure_started(&mut out);
                let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta") {
                    match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "text_delta" => {
                            if let Some(txt) = delta.get("text").and_then(|v| v.as_str()) {
                                if !txt.is_empty() {
                                    if !self.text_open {
                                        self.text_open = true;
                                        out.push_str(&Self::fmt_sse(
                                            "response.output_item.added",
                                            &json!({
                                                "type": "response.output_item.added",
                                                "output_index": 0,
                                                "item": {
                                                    "type": "message",
                                                    "id": self.msg_id,
                                                    "status": "in_progress",
                                                    "role": "assistant",
                                                    "content": []
                                                }
                                            }),
                                        ));
                                    }
                                    self.full_text.push_str(txt);
                                    out.push_str(&Self::fmt_sse(
                                        "response.output_text.delta",
                                        &json!({
                                            "type": "response.output_text.delta",
                                            "item_id": self.msg_id,
                                            "output_index": 0,
                                            "content_index": 0,
                                            "delta": txt
                                        }),
                                    ));
                                }
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta.get("partial_json").and_then(|v| v.as_str()) {
                                if !pj.is_empty() {
                                    if let Some((call_id, _name, args)) =
                                        self.active_tools.get_mut(&idx)
                                    {
                                        args.push_str(pj);
                                        out.push_str(&Self::fmt_sse(
                                            "response.function_call_arguments.delta",
                                            &json!({
                                                "type": "response.function_call_arguments.delta",
                                                "item_id": format!("fc_{}", call_id),
                                                "output_index": idx + 1,
                                                "delta": pj
                                            }),
                                        ));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "error" => {
                let why = val["error"]["message"]
                    .as_str()
                    .unwrap_or("The provider reported an error.")
                    .to_string();
                return self.fail(&why);
            }
            "message_delta" => {
                if let Some(r) = val["delta"]["stop_reason"].as_str() {
                    self.stop_reason = r.to_string();
                }
                if let Some(u) = val.get("usage") {
                    if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
                        self.output_tokens = self.output_tokens.max(o);
                    }
                }
            }
            "message_stop" => {
                let tail = self.finish();
                out.push_str(&String::from_utf8_lossy(&tail));
            }
            _ => {}
        }
        out.into_bytes()
    }

    pub fn fail(&mut self, why: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        failed_response(&self.resp_id, &self.model, why)
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut out = String::new();
        self.ensure_started(&mut out);

        let mut final_output: Vec<Value> = Vec::new();
        if self.text_open || !self.full_text.is_empty() {
            out.push_str(&Self::fmt_sse(
                "response.output_text.done",
                &json!({
                    "type": "response.output_text.done",
                    "item_id": self.msg_id,
                    "output_index": 0,
                    "content_index": 0,
                    "text": self.full_text
                }),
            ));
            let msg_item = json!({
                "type": "message",
                "id": self.msg_id,
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": self.full_text, "annotations": [] }]
            });
            out.push_str(&Self::fmt_sse(
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": 0,
                    "item": msg_item
                }),
            ));
            final_output.push(msg_item);
        }

        let mut tool_indices: Vec<usize> = self.active_tools.keys().copied().collect();
        tool_indices.sort_unstable();
        for idx in tool_indices {
            if let Some((call_id, name, args)) = self.active_tools.get(&idx) {
                let final_args = if args.trim().is_empty() {
                    "{}"
                } else {
                    args.as_str()
                };
                let fc_item = json!({
                    "type": "function_call",
                    "id": format!("fc_{}", call_id),
                    "call_id": call_id,
                    "name": name,
                    "arguments": final_args,
                    "status": "completed"
                });
                out.push_str(&Self::fmt_sse(
                    "response.function_call_arguments.done",
                    &json!({
                        "type": "response.function_call_arguments.done",
                        "item_id": format!("fc_{}", call_id),
                        "output_index": idx + 1,
                        "arguments": final_args
                    }),
                ));
                out.push_str(&Self::fmt_sse(
                    "response.output_item.done",
                    &json!({
                        "type": "response.output_item.done",
                        "output_index": idx + 1,
                        "item": fc_item
                    }),
                ));
                final_output.push(fc_item);
            }
        }

        let short = self.stop_reason == "max_tokens";
        let kind = if short {
            "response.incomplete"
        } else {
            "response.completed"
        };
        out.push_str(&Self::fmt_sse(
            kind,
            &json!({
                "type": kind,
                "response": {
                    "id": self.resp_id,
                    "object": "response",
                    "created_at": now_secs() as u64,
                    "status": if short { "incomplete" } else { "completed" },
                    "incomplete_details": if short { json!({ "reason": "max_output_tokens" }) } else { Value::Null },
                    "model": self.model,
                    "output": final_output,
                    "output_text": self.full_text,
                    "usage": {
                        "input_tokens": self.input_tokens,
                        "output_tokens": self.output_tokens,
                        "total_tokens": self.input_tokens + self.output_tokens,
                        "input_tokens_details": { "cached_tokens": self.cached_tokens }
                    }
                }
            }),
        ));
        out.into_bytes()
    }
}

pub fn load_usage_stats() -> PersistedUsageStats {
    let path = usage_stats_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return PersistedUsageStats::default();
    };
    serde_json::from_str::<PersistedUsageStats>(raw.trim_start_matches('\u{feff}'))
        .unwrap_or_default()
}

pub fn save_usage_stats(stats: &PersistedUsageStats) {
    let path = usage_stats_path();
    if let Ok(body) = serde_json::to_string_pretty(stats) {
        let _ = crate::config::atomic_write_file(&path, body.as_bytes());
    }
}

// ---------------------------------------------------------------------------
// 6. Tier 2: Provider Balance Lookup
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
pub struct BalanceResult {
    pub ok: bool,
    pub display: String,
    pub endpoint: String,
    pub detail: String,
}

pub async fn check_provider_balance(
    client: &reqwest::Client,
    entry: &ProviderEntry,
) -> BalanceResult {
    let key = entry
        .keys
        .iter()
        .map(|k| k.trim())
        .find(|k| !k.is_empty())
        .unwrap_or("");
    if key.is_empty() {
        return BalanceResult {
            ok: false,
            display: "No key".into(),
            endpoint: String::new(),
            detail: "Add an API key first to check balance.".into(),
        };
    }
    let base = normalize_base_url(&entry.base_url);
    let root = base.trim_end_matches("/v1").trim_end_matches('/');
    let candidates = [
        format!("{}/dashboard/billing/credit_grants", base),
        format!("{}/v1/dashboard/billing/credit_grants", root),
        format!("{}/credits", base),
        format!("{}/user/balance", root),
        format!("{}/api/user/self", root),
    ];

    for url in candidates {
        let mut hdrs = reqwest::header::HeaderMap::new();
        if let Ok(uv) = reqwest::header::HeaderValue::from_str(&crate::proxy::last_any_ua()) {
            hdrs.insert(reqwest::header::USER_AGENT, uv);
        }
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", key)) {
            hdrs.insert(reqwest::header::AUTHORIZATION, v);
        }
        apply_provider_headers(&mut hdrs, entry, &base);
        let Ok(resp) = client
            .get(&url)
            .headers(hdrs)
            .timeout(Duration::from_secs(6))
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(val) = resp.json::<Value>().await else {
            continue;
        };
        // Parse common billing JSON schemas
        if let Some(avail) = val.get("total_available").and_then(|v| v.as_f64()) {
            let granted = val
                .get("total_granted")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            return BalanceResult {
                ok: true,
                display: format!("${:.2} left", avail),
                endpoint: url,
                detail: format!("Available: ${:.2} / Granted: ${:.2}", avail, granted),
            };
        }
        if let Some(data) = val.get("data") {
            if let (Some(total), Some(usage)) = (
                data.get("total_credits").and_then(|v| v.as_f64()),
                data.get("total_usage").and_then(|v| v.as_f64()),
            ) {
                let left = (total - usage).max(0.0);
                return BalanceResult {
                    ok: true,
                    display: format!("${:.2} left", left),
                    endpoint: url,
                    detail: format!("Credits: ${:.2} total, ${:.2} used", total, usage),
                };
            }
            if let Some(quota) = data.get("quota").and_then(|v| v.as_f64()) {
                // One-API / New-API quota units (500000 = $1)
                let usd = quota / 500_000.0;
                return BalanceResult {
                    ok: true,
                    display: format!("${:.2} left", usd),
                    endpoint: url,
                    detail: format!("Quota: {:.0} units (~${:.2})", quota, usd),
                };
            }
        }
        if let Some(infos) = val.get("balance_infos").and_then(|v| v.as_array()) {
            if let Some(first) = infos.first() {
                if let Some(tot) = first.get("total_balance").and_then(|v| v.as_str()) {
                    let cur = first
                        .get("currency")
                        .and_then(|v| v.as_str())
                        .unwrap_or("USD");
                    return BalanceResult {
                        ok: true,
                        display: format!("{} {}", tot, cur),
                        endpoint: url,
                        detail: format!("Total balance: {} {}", tot, cur),
                    };
                }
            }
        }
    }

    BalanceResult {
        ok: false,
        display: "Unsupported".into(),
        endpoint: String::new(),
        detail: "This provider does not expose a standard credit/balance endpoint.".into(),
    }
}

// ---------------------------------------------------------------------------
// 7. Tier 2: Multi-Mirror Speedtest
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
pub struct MirrorSpeedResult {
    pub url: String,
    pub ok: bool,
    pub status: u16,
    pub latency_ms: u64,
    pub is_primary: bool,
}

pub async fn speedtest_provider_mirrors(
    client: &reqwest::Client,
    entry: &ProviderEntry,
) -> Vec<MirrorSpeedResult> {
    let primary = normalize_base_url(&entry.base_url);
    let mut urls: Vec<(String, bool)> = Vec::new();
    if !primary.is_empty() {
        urls.push((primary.clone(), true));
    }
    for m in &entry.mirror_urls {
        let norm = normalize_base_url(m);
        if !norm.is_empty() && !urls.iter().any(|(u, _)| u == &norm) {
            urls.push((norm, false));
        }
    }

    let key = entry
        .keys
        .iter()
        .map(|k| k.trim())
        .find(|k| !k.is_empty())
        .unwrap_or("")
        .to_string();

    let mut handles = Vec::with_capacity(urls.len());
    for (url, is_primary) in urls {
        let cl = client.clone();
        let entry_cl = entry.clone();
        let key_cl = key.clone();
        handles.push(tokio::spawn(async move {
            let t0 = Instant::now();
            let mut hdrs = reqwest::header::HeaderMap::new();
            if let Ok(uv) = reqwest::header::HeaderValue::from_str(&crate::proxy::last_any_ua()) {
                hdrs.insert(reqwest::header::USER_AGENT, uv);
            }
            if !key_cl.is_empty() {
                if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", key_cl))
                {
                    hdrs.insert(reqwest::header::AUTHORIZATION, v);
                }
            }
            apply_provider_headers(&mut hdrs, &entry_cl, &url);
            let target = format!("{}/models", url.trim_end_matches('/'));
            match cl
                .get(&target)
                .headers(hdrs)
                .timeout(Duration::from_secs(5))
                .send()
                .await
            {
                Ok(resp) => {
                    let st = resp.status().as_u16();
                    MirrorSpeedResult {
                        url,
                        ok: resp.status().is_success(),
                        status: st,
                        latency_ms: t0.elapsed().as_millis() as u64,
                        is_primary,
                    }
                }
                Err(_) => MirrorSpeedResult {
                    url,
                    ok: false,
                    status: 0,
                    latency_ms: 9999,
                    is_primary,
                },
            }
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        if let Ok(r) = h.await {
            results.push(r);
        }
    }
    results.sort_by(|a, b| b.ok.cmp(&a.ok).then(a.latency_ms.cmp(&b.latency_ms)));
    results
}

// ---------------------------------------------------------------------------
// 8. Tier 1: On-Demand Model Identity Verification ("Spoof Check")
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
pub struct IdentityCheckResult {
    pub verdict: String, // "verified" | "mismatch" | "luna_detected" | "error"
    pub requested_model: String,
    pub reported_model: String,
    pub fingerprint: String,
    pub ttft_ms: u64,
    pub detail: String,
}

pub async fn verify_model_identity(
    client: &reqwest::Client,
    entry: &ProviderEntry,
    model: &str,
) -> IdentityCheckResult {
    let key = entry
        .keys
        .iter()
        .map(|k| k.trim())
        .find(|k| !k.is_empty())
        .unwrap_or("");
    if key.is_empty() {
        return IdentityCheckResult {
            verdict: "error".into(),
            requested_model: model.into(),
            reported_model: String::new(),
            fingerprint: String::new(),
            ttft_ms: 0,
            detail: "Add an API key first.".into(),
        };
    }

    let base = normalize_base_url(&entry.base_url);
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let mut hdrs = reqwest::header::HeaderMap::new();
    if let Ok(uv) = reqwest::header::HeaderValue::from_str(&crate::proxy::last_any_ua()) {
        hdrs.insert(reqwest::header::USER_AGENT, uv);
    }
    if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", key)) {
        hdrs.insert(reqwest::header::AUTHORIZATION, v);
    }
    hdrs.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    apply_provider_headers(&mut hdrs, entry, &base);

    let chat_payload = json!({
        "model": model,
        "messages": [
            { "role": "user", "content": "Reply with exactly: OK" }
        ],
        "max_tokens": 16,
        "temperature": 0
    });

    let mut t0 = Instant::now();
    let mut resp = match client
        .post(&url)
        .headers(hdrs.clone())
        .json(&chat_payload)
        .timeout(Duration::from_secs(18))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return IdentityCheckResult {
                verdict: "error".into(),
                requested_model: model.into(),
                reported_model: String::new(),
                fingerprint: String::new(),
                ttft_ms: t0.elapsed().as_millis() as u64,
                detail: format!("Request failed: {}", e),
            };
        }
    };
    let mut ttft_ms = t0.elapsed().as_millis() as u64;
    let mut status = resp.status();

    // Auto-fallback to /responses for Responses-only Codex/Astra relays
    if matches!(status.as_u16(), 400 | 404 | 405) {
        let resp_url = format!("{}/responses", base.trim_end_matches('/'));
        let resp_payload = json!({
            "model": model,
            "input": "Reply with exactly: OK",
            "max_output_tokens": 16
        });
        t0 = Instant::now();
        if let Ok(r2) = client
            .post(&resp_url)
            .headers(hdrs)
            .json(&resp_payload)
            .timeout(Duration::from_secs(18))
            .send()
            .await
        {
            ttft_ms = t0.elapsed().as_millis() as u64;
            status = r2.status();
            resp = r2;
        }
    }
    let hdr_model = resp
        .headers()
        .get("openai-model")
        .or_else(|| resp.headers().get("x-model"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let body = resp.bytes().await.unwrap_or_default();
    if !status.is_success() {
        return IdentityCheckResult {
            verdict: "error".into(),
            requested_model: model.into(),
            reported_model: hdr_model,
            fingerprint: String::new(),
            ttft_ms,
            detail: format!("HTTP {} from upstream", status.as_u16()),
        };
    }

    let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let reported = extract_model_from_value(&val)
        .filter(|s| !s.is_empty())
        .unwrap_or(hdr_model);
    let fp = val
        .get("system_fingerprint")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if is_luna_model(&reported) {
        return IdentityCheckResult {
            verdict: "luna_detected".into(),
            requested_model: model.into(),
            reported_model: reported.clone(),
            fingerprint: fp,
            ttft_ms,
            detail: format!(
                "Blocked: relay silently routed to Luna model '{}'.",
                reported
            ),
        };
    }

    let req_norm = norm_model_id(model);
    let rep_norm = norm_model_id(&reported);
    if !rep_norm.is_empty() && rep_norm != req_norm && !rep_norm.starts_with(&req_norm) {
        return IdentityCheckResult {
            verdict: "mismatch".into(),
            requested_model: model.into(),
            reported_model: reported.clone(),
            fingerprint: fp,
            ttft_ms,
            detail: format!(
                "Model swap detected: requested '{}' but upstream reported '{}'.",
                model, reported
            ),
        };
    }

    IdentityCheckResult {
        verdict: "verified".into(),
        requested_model: model.into(),
        reported_model: if reported.is_empty() {
            model.into()
        } else {
            reported
        },
        fingerprint: fp.clone(),
        ttft_ms,
        detail: format!(
            "Identity matches ({}ms){}",
            ttft_ms,
            if fp.is_empty() {
                String::new()
            } else {
                format!(" · fp: {}", fp)
            }
        ),
    }
}

// ---------------------------------------------------------------------------
// 9. Tier 1: Environment Variable Conflict Scanner
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
pub struct EnvConflict {
    pub name: String,
    pub masked_value: String,
    pub risk: String,
}

const WATCHED_ENV_VARS: &[(&str, &str)] = &[
    (
        "OPENAI_BASE_URL",
        "Overrides OpenAI/Codex base URL globally",
    ),
    (
        "OPENAI_API_KEY",
        "May override Codex provider key selection",
    ),
    ("CODEX_API_KEY", "Forces Codex CLI auth key"),
    ("ANTHROPIC_BASE_URL", "Overrides Claude Code base URL"),
    ("ANTHROPIC_API_KEY", "May override Claude Code auth token"),
];

pub fn scan_env_conflicts() -> Vec<EnvConflict> {
    let mut out = Vec::new();
    for (name, risk) in WATCHED_ENV_VARS {
        let val = get_user_env_var(name);
        if val.is_empty() {
            continue;
        }
        // Ignore our own local Exo Switch proxy wiring
        if val.starts_with(&format!("{}/", crate::config::base_local_url()))
            || val == "exo-local-key"
        {
            continue;
        }
        let chars: Vec<char> = val.chars().collect();
        let masked = if chars.len() > 12 {
            let head: String = chars[..6].iter().collect();
            let tail: String = chars[chars.len() - 4..].iter().collect();
            format!("{}...{}", head, tail)
        } else {
            "***".to_string()
        };
        out.push(EnvConflict {
            name: (*name).to_string(),
            masked_value: masked,
            risk: (*risk).to_string(),
        });
    }
    out
}

pub fn clear_env_conflicts(names: &[String]) -> usize {
    let mut cleared = 0;
    for n in names {
        if WATCHED_ENV_VARS.iter().any(|(w, _)| *w == n.as_str()) {
            delete_user_env_var(n);
            cleared += 1;
        }
    }
    cleared
}

#[cfg(test)]
#[test]
fn chat_bridge_forwards_only_explicit_reasoning_effort() {
    let convert = |request: Value| -> Value {
        let body = responses_to_chat_completions(request.to_string().as_bytes()).unwrap();
        serde_json::from_slice(&body).unwrap()
    };
    let mut request = json!({"model":"gpt-6.3-astra","input":"hello"});
    assert!(convert(request.clone()).get("reasoning_effort").is_none());
    for level in ["none", "low", "medium", "high", "xhigh", "max"] {
        request["reasoning"] = json!({"effort":level});
        let chat = convert(request.clone());
        assert_eq!(chat["reasoning_effort"], level);
        assert!(chat.get("reasoning").is_none());
    }
    for invalid in [Value::Null, json!("   "), json!(false), json!(42)] {
        request["reasoning"] = json!({"effort":invalid});
        assert!(convert(request.clone()).get("reasoning_effort").is_none());
    }
}

#[cfg(test)]
mod claude_bridge_tests {
    use super::*;

    #[test]
    fn adaptive_thinking_maps_effort_for_claude_56_and_omits_temperature() {
        let req = json!({
            "model": "claude-opus-5-6",
            "input": "Solve this.",
            "temperature": 0.4,
            "reasoning": { "effort": "none" }
        })
        .to_string();
        let out_bytes = responses_to_anthropic_messages(req.as_bytes()).unwrap();
        let out: Value = serde_json::from_slice(&out_bytes).unwrap();
        assert_eq!(out["thinking"]["type"], "adaptive");
        assert_eq!(out["output_config"]["effort"], "low");
        assert!(out.get("temperature").is_none());

        let plain = json!({
            "model": "claude-opus-5-6",
            "input": "Hello",
            "temperature": 0.3
        })
        .to_string();
        let plain_out: Value =
            serde_json::from_slice(&responses_to_anthropic_messages(plain.as_bytes()).unwrap())
                .unwrap();
        assert!(plain_out.get("thinking").is_none());
        assert_eq!(plain_out["temperature"], 0.3);
    }
}
