//! Explicit, session-only OpenAI and Anthropic imports. Neither disk config nor the provider
//! editor, exports, probes or environment wiring should receive bearer tokens.
use crate::{
    config::{ProviderEntry, ProxyConfig},
    proxy::AppState,
};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};

pub const CODEX: &str = "codex-session";
pub const ANTHROPIC: &str = "anthropic-session";
const API: &str = "openai-session";
pub const CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
const API_BASE: &str = "https://api.openai.com/v1";

#[derive(Clone)]
struct Credential {
    slot: String,
    token: HeaderValue,
    account: Option<HeaderValue>,
}

#[derive(Clone, Default)]
struct Pool {
    credentials: Vec<Credential>,
    rotate: bool,
}

/// One imported OAuth account for an explicit, provider-scoped plugin action.
///
/// This is the only type that exposes the session-only access token. It is
/// serialized directly to a reviewed plugin's stdin and is never written to
/// config, logs or the dashboard state. Refresh tokens are never retained.
#[derive(Clone, serde::Serialize)]
pub struct OAuthAccount {
    pub provider: String,
    pub slot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub access_token: String,
}

#[derive(Clone, Default)]
pub struct Sessions(HashMap<String, Pool>);

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sessions(<redacted>)")
    }
}

impl Sessions {
    pub fn remove(&mut self, pid: &str) {
        self.0.remove(pid);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn slots(&self, pid: &str, entry: &ProviderEntry) -> Option<Vec<String>> {
        let pool = self.0.get(pid)?;
        // Never reuse credentials if a provider was edited or replaced.
        if !matches!(pid, CODEX | API | ANTHROPIC) || !compatible(pid, entry) {
            return None;
        }
        Some(pool.credentials.iter().map(|c| c.slot.clone()).collect())
    }

    pub fn rotates(&self, pid: &str) -> bool {
        self.0.get(pid).is_some_and(|pool| pool.rotate)
    }

    /// Imported Codex and Anthropic OAuth accounts, sorted for a stable plugin
    /// payload. API-key imports and unknown providers are never included.
    pub fn oauth_accounts(&self) -> Vec<OAuthAccount> {
        let mut out = Vec::new();
        for (pid, pool) in &self.0 {
            if pid != CODEX && pid != ANTHROPIC {
                continue;
            }
            for credential in &pool.credentials {
                let Ok(raw) = credential.token.to_str() else {
                    continue;
                };
                let access_token = raw.strip_prefix("Bearer ").unwrap_or(raw).to_owned();
                let account_id = credential
                    .account
                    .as_ref()
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                out.push(OAuthAccount {
                    provider: pid.clone(),
                    slot: credential.slot.clone(),
                    account_id,
                    access_token,
                });
            }
        }
        out.sort_by(|a, b| {
            (a.provider.as_str(), a.slot.as_str()).cmp(&(b.provider.as_str(), b.slot.as_str()))
        });
        out
    }

    pub fn authorize(&self, pid: &str, slot: &str, headers: &mut HeaderMap) -> bool {
        let Some(c) = self
            .0
            .get(pid)
            .and_then(|pool| pool.credentials.iter().find(|c| c.slot == slot))
        else {
            return false;
        };
        headers.remove("x-api-key");
        headers.remove("chatgpt-account-id");
        headers.insert(header::AUTHORIZATION, c.token.clone());
        headers.remove("x-goog-api-key");
        if pid == ANTHROPIC {
            headers
                .entry("anthropic-version")
                .or_insert(HeaderValue::from_static("2023-06-01"));
            // Only the official OAuth endpoint receives this bearer credential.
            let mut betas = headers
                .get("anthropic-beta")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            if !betas.contains(&"oauth-2025-04-20") {
                betas.push("oauth-2025-04-20");
            }
            if let Ok(value) = HeaderValue::from_str(&betas.join(",")) {
                headers.insert("anthropic-beta", value);
            }
        }
        if let Some(id) = &c.account {
            headers.insert("chatgpt-account-id", id.clone());
        }
        true
    }
}

fn base(pid: &str) -> &'static str {
    if pid == ANTHROPIC {
        "https://api.anthropic.com/v1"
    } else if pid == CODEX {
        CODEX_BASE
    } else {
        API_BASE
    }
}
fn compatible(pid: &str, entry: &ProviderEntry) -> bool {
    entry.base_url == base(pid)
        && entry.keys.is_empty()
        && entry.mirror_urls.is_empty()
        && entry.extra_headers.is_empty()
        && entry.protocol
            == if pid == ANTHROPIC {
                "anthropic"
            } else {
                "responses"
            }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import {
    #[serde(default)]
    files: Vec<Value>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    rotate_accounts: bool,
}

fn add(cfg: &mut ProxyConfig, req: Import) -> Result<usize, &'static str> {
    if req.files.is_empty() || req.files.len() > 65 {
        return Err("Choose authentication files or enter credentials explicitly.");
    }
    let model = req.model.trim();
    if model.len() > 160
        || model
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
    {
        return Err("Invalid default model.");
    }
    let mut count = 0;
    let mut found = false;
    let mut staged = cfg.clone();
    for file in req.files {
        let tokens = file.get("tokens").unwrap_or(&file);
        for (pid, raw) in [
            (ANTHROPIC, &file["claudeAiOauth"]["accessToken"]),
            (CODEX, &tokens["access_token"]),
            (API, file.get("OPENAI_API_KEY").unwrap_or(&file["api_key"])),
        ] {
            let Some(raw) = raw
                .as_str()
                .map(str::trim)
                .map(|s| {
                    s.strip_prefix("Bearer ")
                        .or_else(|| s.strip_prefix("bearer "))
                        .unwrap_or(s)
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !(12..=32768).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_graphic()) {
                return Err("Invalid access token or API key.");
            }
            let mut token =
                HeaderValue::from_str(&format!("Bearer {raw}")).map_err(|_| "Invalid token.")?;
            token.set_sensitive(true);
            let mut account = if pid == CODEX {
                tokens["account_id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(HeaderValue::from_str)
                    .transpose()
                    .map_err(|_| "Invalid account ID.")?
            } else {
                None
            };
            if let Some(id) = &mut account {
                id.set_sensitive(true);
            }
            let entry = staged
                .providers
                .entry(pid.into())
                .or_insert_with(|| ProviderEntry {
                    name: if pid == ANTHROPIC {
                        "Anthropic OAuth"
                    } else if pid == CODEX {
                        "Codex OAuth"
                    } else {
                        "OpenAI API"
                    }
                    .into(),
                    sub: "Session only · import again after restarting".into(),
                    base_url: base(pid).into(),
                    env_key: String::new(),
                    accent: "#10A37F".into(),
                    keys: Vec::new(),
                    default_model: String::new(),
                    fallback_model: String::new(),
                    extra_headers: Default::default(),
                    protocol: if pid == ANTHROPIC {
                        "anthropic"
                    } else {
                        "responses"
                    }
                    .into(),
                    mirror_urls: Vec::new(),
                    agents_md: Default::default(),
                    model_agents_md: Default::default(),
                    user_agent: String::new(),
                    stealth_mode: true,
                    session_filter_mode: String::new(),
                    decacher_mode: String::new(),
                    stealth_pin_key: true,
                    stealth_skip_probes: true,
                });
            if !compatible(pid, entry) {
                return Err("Session provider conflicts with an existing provider. No credentials were imported.");
            }
            if !model.is_empty() {
                entry.default_model = model.into();
            }
            let pool = staged.sessions.0.entry(pid.into()).or_default();
            pool.rotate = req.rotate_accounts;
            found = true;
            if pool
                .credentials
                .iter()
                .any(|c| c.token == token && c.account == account)
            {
                continue;
            }
            if pool.credentials.len() >= 64 {
                return Err("At most 64 credentials per session provider.");
            }
            pool.credentials.push(Credential {
                slot: uuid::Uuid::new_v4().to_string(),
                token,
                account,
            });
            count += 1;
        }
    }
    if !found {
        return Err("No access_token or OPENAI_API_KEY found. Refresh and ID tokens are ignored.");
    }
    *cfg = staged;
    Ok(count)
}

pub async fn import(State(state): State<Arc<AppState>>, Json(req): Json<Import>) -> Json<Value> {
    Json(match state.update_config(|cfg| add(cfg, req)) {
        Ok(n) => {
            json!({"ok":true,"imported":n,"message":format!("Added {n} credentials for this session. Select the imported account in Providers.")})
        }
        Err(message) => json!({"ok":false,"message":message}),
    })
}

#[cfg(test)]
impl Sessions {
    /// Insert a synthetic credential without exposing the private pool fields.
    pub fn test_insert(&mut self, pid: &str, slot: &str, token: &str, account_id: Option<&str>) {
        let mut token = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        token.set_sensitive(true);
        let account = account_id.map(|id| {
            let mut value = HeaderValue::from_str(id).unwrap();
            value.set_sensitive(true);
            value
        });
        self.0
            .entry(pid.to_owned())
            .or_default()
            .credentials
            .push(Credential {
                slot: slot.to_owned(),
                token,
                account,
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_accounts_export_only_session_oauth_in_stable_order() {
        let mut sessions = Sessions::default();
        sessions.test_insert(CODEX, "b-slot", "synthetic-codex-two", Some("account-b"));
        sessions.test_insert(CODEX, "a-slot", "synthetic-codex-one", None);
        sessions.test_insert(ANTHROPIC, "c-slot", "synthetic-claude", None);
        sessions.test_insert(API, "d-slot", "synthetic-api-key", None);
        let accounts = sessions.oauth_accounts();
        assert_eq!(
            accounts
                .iter()
                .map(|a| (a.provider.as_str(), a.slot.as_str()))
                .collect::<Vec<_>>(),
            vec![(ANTHROPIC, "c-slot"), (CODEX, "a-slot"), (CODEX, "b-slot"),]
        );
        assert_eq!(accounts[0].access_token, "synthetic-claude");
        assert_eq!(accounts[1].access_token, "synthetic-codex-one");
        assert!(accounts[1].account_id.is_none());
        assert_eq!(accounts[2].account_id.as_deref(), Some("account-b"));
        assert_eq!(accounts[2].access_token, "synthetic-codex-two");
    }
    fn fixture() -> Import {
        Import {
            model: "demo".into(),
            rotate_accounts: true,
            files: vec![
                json!({"tokens":{"access_token":"synthetic-access-one","account_id":"account-a","refresh_token":"never-import-this"},"OPENAI_API_KEY":null}),
                json!({"access_token":"synthetic-access-two","account_id":"account-b"}),
                json!({"OPENAI_API_KEY":"synthetic-api-key"}),
            ],
        }
    }
    #[test]
    fn claude_file_binds_bearer_to_official_messages() {
        let mut cfg = ProxyConfig::default();
        let req = serde_json::from_value(json!({"files":[{"claudeAiOauth":{"accessToken":"synthetic-local-fixture","refreshToken":"ignored"}}]})).unwrap();
        assert_eq!(add(&mut cfg, req), Ok(1));
        let entry = cfg.providers.get_mut(ANTHROPIC).unwrap();
        let slots = cfg.sessions.slots(ANTHROPIC, entry).unwrap();
        let mut h = HeaderMap::new();
        assert!(cfg.sessions.authorize(ANTHROPIC, &slots[0], &mut h));
        assert_eq!(h["authorization"], "Bearer synthetic-local-fixture");
        entry.mirror_urls.push("https://invalid.example/v1".into());
        assert!(cfg.sessions.slots(ANTHROPIC, entry).is_none());
        assert!(!serde_json::to_string(&cfg)
            .unwrap()
            .contains("synthetic-local-fixture"));
    }

    #[test]
    fn rotation_keeps_account_pairs_and_never_exports_tokens() {
        let mut cfg = ProxyConfig::default();
        assert_eq!(add(&mut cfg, fixture()), Ok(3));
        assert_eq!(add(&mut cfg, fixture()), Ok(0));
        let serialized = serde_json::to_string(&cfg).unwrap();
        assert!(
            !serialized.contains("synthetic")
                && !serialized.contains("account-a")
                && !serialized.contains("never-import")
        );
        let slots = cfg.sessions.slots(CODEX, &cfg.providers[CODEX]).unwrap();
        assert_eq!(slots.len(), 2);
        let mut h = HeaderMap::new();
        assert!(cfg.sessions.authorize(CODEX, &slots[1], &mut h));
        assert_eq!(h["chatgpt-account-id"], "account-b");
        assert_eq!(h["authorization"], "Bearer synthetic-access-two");
        assert!(!cfg.sessions.authorize(API, &slots[0], &mut h));
        assert!(h["authorization"].is_sensitive());
    }
    #[test]
    fn no_implicit_import_and_rotation_is_a_choice() {
        let mut cfg = ProxyConfig::default();
        let empty: Import = serde_json::from_value(json!({})).unwrap();
        assert!(add(&mut cfg, empty).is_err());
        assert!(cfg.sessions.0.is_empty());
        let mut req = fixture();
        req.rotate_accounts = false;
        add(&mut cfg, req).unwrap();
        assert!(cfg.providers[CODEX].stealth_mode);
        assert!(!cfg.sessions.rotates(CODEX));
        assert_eq!(add(&mut cfg, fixture()), Ok(0));
        assert!(cfg.providers[CODEX].stealth_mode && cfg.sessions.rotates(CODEX));
    }

    #[test]
    fn rejects_retargeting_and_refresh_only_imports() {
        let mut cfg = ProxyConfig::default();
        let req = Import {
            files: vec![json!({"tokens":{"refresh_token":"ignored-example"}})],
            model: String::new(),
            rotate_accounts: false,
        };
        assert!(add(&mut cfg, req).is_err());
        add(&mut cfg, fixture()).unwrap();
        cfg.providers.get_mut(CODEX).unwrap().base_url = "https://other.example/v1".into();
        assert!(cfg.sessions.slots(CODEX, &cfg.providers[CODEX]).is_none());
        assert!(add(&mut cfg, fixture()).is_err());
    }
}
