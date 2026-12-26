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

pub fn blocked(name: &str, extra: &[String]) -> bool {
    let name = name.trim().strip_prefix("models/").unwrap_or(name.trim());
    is_luna_model(name) || extra.iter().any(|id| id.eq_ignore_ascii_case(name))
}

pub fn blocked_protocol_model(obj: &Value, extra: &[String]) -> Option<String> {
    let map = obj.as_object()?;
    let candidates = [
        map.get("model").and_then(|v| v.as_str()),
        map.get("modelVersion").and_then(|v| v.as_str()),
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
        if blocked(c, extra) {
            return Some(c.trim().to_string());
        }
    }
    None
}

pub fn obj_has_protocol_model(obj: &Value) -> bool {
    let Some(map) = obj.as_object() else {
        return false;
    };
    if map.get("modelVersion").and_then(|v| v.as_str()).is_some()
        || map.get("model").and_then(|v| v.as_str()).is_some()
    {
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
    #[allow(dead_code)]
    pub saw_model: bool,
    pub saw_delta: bool,
    pub detected_model: Option<String>,
    pub carry: String,
}

fn raw_model_regex() -> &'static Regex {
    static RAW_MODEL_RE: OnceLock<Regex> = OnceLock::new();
    RAW_MODEL_RE.get_or_init(|| Regex::new(r#""model"\s*:\s*"([^"]{1,160})""#).unwrap())
}

pub fn scan_sse_lines(buf: &str, extra: &[String]) -> SseScanResult {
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
                if let Some(caps) = raw_model_regex().captures(payload) {
                    if let Some(m) = caps.get(1) {
                        let m_str = m.as_str().trim();
                        if blocked(m_str, extra) {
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

        if let Some(bad) = blocked_protocol_model(&obj, extra) {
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
            if ev_type.ends_with(".delta")
                || map.contains_key("delta")
                || map.contains_key("choices")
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
        map.get("modelVersion").and_then(|v| v.as_str()),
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
                "Blocked by Exo Switch: '{}' is blocked by the model policy (source={}, provider={}). Switch provider or model.",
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

pub fn strip_blocked_models(body: &[u8], extra: &[String]) -> Option<Vec<u8>> {
    let mut obj: Value = serde_json::from_slice(body).ok()?;
    let key = if obj.get("data").is_some() {
        "data"
    } else {
        "models"
    };
    let data = obj.get_mut(key)?.as_array_mut()?;
    let orig_len = data.len();
    data.retain(|item| {
        let id = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .or_else(|| item.as_str())
            .unwrap_or("");
        !blocked(id, extra)
    });
    if data.len() != orig_len {
        serde_json::to_vec(&obj).ok()
    } else {
        None
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    #[test]
    fn exact_extra_ids_are_checked_in_native_metadata_and_lists_only() {
        let ids = vec!["small-fast".to_owned()];
        assert!(blocked("SMALL-fast", &ids) && blocked("gpt-luna", &ids));
        assert!(!blocked("small-faster", &ids));
        assert_eq!(
            scan_sse_lines("data: {\"modelVersion\":\"small-fast\"}\n", &ids)
                .bad_luna
                .as_deref(),
            Some("small-fast")
        );
        assert!(blocked_protocol_model(&json!({"content":"small-fast"}), &ids).is_none());
        let list = strip_blocked_models(
            br#"{"models":[{"name":"models/small-fast"},{"name":"models/large"}]}"#,
            &ids,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&list).unwrap()["models"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
