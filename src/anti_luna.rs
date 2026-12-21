use crate::config::trace_line;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

fn luna_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^a-z])luna(?:$|[^a-z])|gpt[-_.\d]*luna").expect("valid luna regex")
    })
}

pub fn is_luna_model(name: &str) -> bool {
    let s = name.trim();
    !s.is_empty() && luna_regex().is_match(s)
}

pub fn extract_protocol_luna(obj: &Value) -> Option<String> {
    let map = obj.as_object()?;
    let candidates = [
        map.get("model").and_then(|v| v.as_str()),
        map.get("response")
            .and_then(|r| r.as_object())
            .and_then(|r| r.get("model"))
            .and_then(|v| v.as_str()),
        map.get("message")
            .and_then(|m| m.as_object())
            .and_then(|m| m.get("model"))
            .and_then(|v| v.as_str()),
    ];
    for c in candidates.into_iter().flatten() {
        if is_luna_model(c) {
            return Some(c.trim().to_string());
        }
    }
    None
}

pub fn obj_has_protocol_model(obj: &Value) -> bool {
    let Some(map) = obj.as_object() else {
        return false;
    };
    if map.get("model").and_then(|v| v.as_str()).is_some() {
        return true;
    }
    if map
        .get("response")
        .and_then(|r| r.as_object())
        .and_then(|r| r.get("model"))
        .and_then(|v| v.as_str())
        .is_some()
    {
        return true;
    }
    if map
        .get("message")
        .and_then(|m| m.as_object())
        .and_then(|m| m.get("model"))
        .and_then(|v| v.as_str())
        .is_some()
    {
        return true;
    }
    false
}

pub struct SseScanResult {
    pub bad_luna: Option<String>,
    pub saw_model: bool,
    pub saw_delta: bool,
    pub detected_model: Option<String>,
    pub carry: String,
}

pub fn scan_sse_lines(buf: &str) -> SseScanResult {
    if !buf.contains('\n') {
        return SseScanResult {
            bad_luna: None,
            saw_model: false,
            saw_delta: false,
            detected_model: None,
            carry: buf.to_string(),
        };
    }

    let mut lines: Vec<&str> = buf.split('\n').collect();
    let carry = lines.pop().unwrap_or("").to_string();
    let mut saw_model = false;
    let mut saw_delta = false;
    let mut detected_model: Option<String> = None;

    for raw_line in lines {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let payload = if let Some(rest) = line.strip_prefix("data:") {
            rest.trim()
        } else if line.starts_with('{') {
            line
        } else {
            continue;
        };

        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }

        let Ok(obj) = serde_json::from_str::<Value>(payload) else {
            // Fast fallback if an upstream sends a malformed/truncated JSON SSE frame containing a Luna model
            if payload.contains("\"model\"") {
                static RAW_MODEL_RE: OnceLock<Regex> = OnceLock::new();
                let re = RAW_MODEL_RE
                    .get_or_init(|| Regex::new(r#""model"\s*:\s*"([^"]{1,160})""#).unwrap());
                if let Some(caps) = re.captures(payload) {
                    if let Some(m) = caps.get(1) {
                        let m_str = m.as_str().trim();
                        if is_luna_model(m_str) {
                            return SseScanResult {
                                bad_luna: Some(m_str.to_string()),
                                saw_model: true,
                                saw_delta,
                                detected_model,
                                carry,
                            };
                        }
                        if detected_model.is_none() && !m_str.is_empty() {
                            detected_model = Some(m_str.to_string());
                            saw_model = true;
                        }
                    }
                }
            }
            continue;
        };

        if let Some(bad) = extract_protocol_luna(&obj) {
            return SseScanResult {
                bad_luna: Some(bad),
                saw_model: true,
                saw_delta,
                detected_model,
                carry,
            };
        }

        if detected_model.is_none() {
            if let Some(m) = extract_model_from_value(&obj) {
                detected_model = Some(m);
            }
        }

        if obj_has_protocol_model(&obj) {
            saw_model = true;
        }

        if let Some(map) = obj.as_object() {
            let ev_type = map.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ev_type.ends_with(".delta") || map.contains_key("delta") || map.contains_key("choices")
            {
                saw_delta = true;
            }
        }
    }

    SseScanResult {
        bad_luna: None,
        saw_model,
        saw_delta,
        detected_model,
        carry,
    }
}

pub fn extract_model_from_value(obj: &Value) -> Option<String> {
    let map = obj.as_object()?;
    for cand in [
        map.get("model").and_then(|v| v.as_str()),
        map.get("response")
            .and_then(|r| r.as_object())
            .and_then(|r| r.get("model"))
            .and_then(|v| v.as_str()),
        map.get("message")
            .and_then(|m| m.as_object())
            .and_then(|m| m.get("model"))
            .and_then(|v| v.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        let s = cand.trim();
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }
    None
}

pub fn luna_block_response(
    bad_model: &str,
    pid_hint: &str,
    direction: &str,
    status: StatusCode,
) -> Response {
    let pid_label = if pid_hint.is_empty() { "-" } else { pid_hint };
    trace_line(&format!(
        "LUNA_BLOCKED    | pid={:<11} | dir={:<14} | model={}",
        pid_label, direction, bad_model
    ));
    let payload = json!({
        "error": {
            "message": format!(
                "Blocked by Exo Switch: '{}' is a banned Luna model (source={}, provider={}). Switch provider or model.",
                bad_model,
                direction,
                if pid_hint.is_empty() { "active" } else { pid_hint }
            ),
            "type": "luna_blocked",
            "code": "model_not_allowed"
        }
    });
    (status, Json(payload)).into_response()
}

pub fn strip_luna_from_models_json(body: &[u8]) -> Option<Vec<u8>> {
    let mut obj: Value = serde_json::from_slice(body).ok()?;
    let data = obj.get_mut("data")?.as_array_mut()?;
    let orig_len = data.len();
    data.retain(|item| {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
        !is_luna_model(id)
    });
    if data.len() != orig_len {
        serde_json::to_vec(&obj).ok()
    } else {
        None
    }
}
