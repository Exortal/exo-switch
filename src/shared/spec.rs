//! How to reach an MCP server, the same for every app.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Spec {
    /// A program the app starts.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    /// The older kind of web server; some apps no longer support it.
    Sse {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

const MAX_NAME: usize = 32;

/// Names every app accepts.
pub fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if name.is_empty() || name.len() > MAX_NAME || !name.chars().all(plain) {
        return Err(format!(
            "A server's name can only have letters, digits, - and _, up to {MAX_NAME} of them."
        ));
    }
    Ok(())
}

impl Spec {
    pub fn check(&self) -> Result<(), String> {
        let bad = |text: &str| text.contains(['\n', '\r', '\0']);
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                if command.trim().is_empty() {
                    return Err("Enter the command that starts the server.".to_string());
                }
                if bad(command) || args.iter().any(|a| a.contains('\0')) {
                    return Err("The command has a character that can't be used.".to_string());
                }
                if env.iter().any(|(k, v)| {
                    k.trim().is_empty() || k.contains('=') || bad(k) || v.contains('\0')
                }) {
                    return Err("Every environment variable needs a plain name.".to_string());
                }
                if cwd.as_ref().is_some_and(|c| c.trim().is_empty() || bad(c)) {
                    return Err("The folder isn't valid.".to_string());
                }
            }
            Self::Http { url, headers } | Self::Sse { url, headers } => {
                let web = reqwest::Url::parse(url)
                    .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
                if !web || bad(url) {
                    return Err(
                        "Enter a full address that starts with http:// or https://.".to_string()
                    );
                }
                if headers
                    .iter()
                    .any(|(k, v)| k.trim().is_empty() || k.contains(':') || bad(k) || bad(v))
                {
                    return Err("Every header needs a name and a value on one line.".to_string());
                }
            }
        }
        Ok(())
    }

    /// Reads an entry in the way most apps write it. `None` if it isn't a server.
    pub fn parse(entry: &Map<String, Value>) -> Option<Self> {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
        let pairs = |key: &str| {
            let map = entry.get(key).and_then(Value::as_object);
            map.into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), plain(v)?)))
                .collect()
        };
        let kind = text("type")
            .or_else(|| text("transport"))
            .unwrap_or_default();
        if let Some(command) = text("command") {
            let args = entry.get("args").and_then(Value::as_array);
            let args = args.into_iter().flatten().filter_map(plain).collect();
            return Some(Self::Stdio {
                command,
                args,
                env: pairs("env"),
                cwd: text("cwd"),
            });
        }
        let (url, headers) = (text("url")?, pairs("headers"));
        Some(if kind == "sse" {
            Self::Sse { url, headers }
        } else {
            Self::Http { url, headers }
        })
    }
}

fn plain(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}
