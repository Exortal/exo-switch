use crate::config::{get_user_env_var, ProviderEntry, ProxyConfig};
use std::collections::BTreeMap;

pub struct BuiltinProvider {
    pub id: &'static str,
    pub name: &'static str,
    pub sub: &'static str,
    pub base_url: &'static str,
    pub env_key: &'static str,
    pub accent: &'static str,
    pub default_key: &'static str,
    pub default_model: &'static str,
    pub headers: &'static [(&'static str, &'static str)],
}

pub const BUILTIN_PROVIDERS: &[BuiltinProvider] = &[
    BuiltinProvider {
        id: "omniai",
        name: "OmniAI",
        sub: "sub.omniai.cc - Relay",
        base_url: "https://sub.omniai.cc/v1",
        env_key: "OMNIAI_API_KEY",
        accent: "#34D399",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "12zx",
        name: "12ZX",
        sub: "api.12zx.net - Relay",
        base_url: "https://api.12zx.net/v1",
        env_key: "ZX_12ZX_API_KEY",
        accent: "#38BDF8",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "keyruo",
        name: "Keyruo",
        sub: "keyruo.com - Relay",
        base_url: "https://keyruo.com/v1",
        env_key: "KEYRUO_API_KEY",
        accent: "#60A5FA",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "novalyte",
        name: "Novalyte",
        sub: "api.novalyte.cn - Relay",
        base_url: "https://api.novalyte.cn/v1",
        env_key: "NOVALYTE_API_KEY",
        accent: "#818CF8",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "jarvisai",
        name: "JarvisAI",
        sub: "jarvisai.to - Relay",
        base_url: "https://jarvisai.to/v1",
        env_key: "JARVISAI_API_KEY",
        accent: "#10B981",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "chatflowsai",
        name: "ChatflowsAI",
        sub: "ai.chatflowsai.com - Relay",
        base_url: "https://ai.chatflowsai.com/v1",
        env_key: "CHATFLOWSAI_API_KEY",
        accent: "#06B6D4",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "freegg",
        name: "FreeGG",
        sub: "freegg.app - Free Tier",
        base_url: "https://freegg.app/v1",
        env_key: "FREEGG_API_KEY",
        accent: "#22C55E",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "xingchi",
        name: "Xingchi",
        sub: "xingchiapi.com - Relay",
        base_url: "https://xingchiapi.com/v1",
        env_key: "XINGCHI_API_KEY",
        accent: "#A855F7",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "patchbay",
        name: "Patchbay",
        sub: "patchbay.cx - Relay",
        base_url: "https://patchbay.cx/v1",
        env_key: "PATCHBAY_API_KEY",
        accent: "#F59E0B",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "duduplus",
        name: "DuduPlus",
        sub: "api.duduplus.com - Relay",
        base_url: "https://api.duduplus.com/v1",
        env_key: "DUDUPLUS_API_KEY",
        accent: "#FB923C",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "boongle",
        name: "Boongle AI",
        sub: "boongle-ai.bond - Relay",
        base_url: "https://boongle-ai.bond/v1",
        env_key: "BOONGLE_API_KEY",
        accent: "#F43F5E",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "hex",
        name: "Hex Gateway",
        sub: "gateway.hexide.fun - Gateway",
        base_url: "https://gateway.hexide.fun/v1",
        env_key: "HEX_API_KEY",
        accent: "#E879F9",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "bansos",
        name: "Bansos Gratis",
        sub: "bansos.gratis - 500M/wk (20 RPM)",
        base_url: "https://bansos.gratis/v1",
        env_key: "BANSOS_API_KEY",
        accent: "#FACC15",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "exosai",
        name: "ExosAI",
        sub: "api.exosai.tech - Free Tier",
        base_url: "https://api.exosai.tech/v1",
        env_key: "EXOSAI_API_KEY",
        accent: "#22C55E",
        default_key: "",
        default_model: "gpt-6.3-astra:free",
        headers: &[("X-ExosAI-Client", "codex"), ("X-ExosAI-Free-Only", "true")],
    },
    BuiltinProvider {
        id: "fxqidian",
        name: "FXQidian",
        sub: "fxqidian.de5.net - Relay",
        base_url: "https://fxqidian.de5.net/v1",
        env_key: "FXQIDIAN_API_KEY",
        accent: "#14B8A6",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "chatanywhere",
        name: "ChatAnywhere",
        sub: "api.chatanywhere.tech - Relay",
        base_url: "https://api.chatanywhere.tech/v1",
        env_key: "CHATANYWHERE_API_KEY",
        accent: "#38BDF8",
        default_key: "",
        default_model: "",
        headers: &[],
    },
    BuiltinProvider {
        id: "routixai",
        name: "RoutixAI",
        sub: "routixai.online - Gateway",
        base_url: "https://routixai.online/v1",
        env_key: "ROUTIXAI_API_KEY",
        accent: "#8B5CF6",
        default_key: "",
        default_model: "",
        headers: &[],
    },
];

pub fn builtin_order_index(pid: &str) -> usize {
    BUILTIN_PROVIDERS
        .iter()
        .position(|b| b.id.eq_ignore_ascii_case(pid))
        .unwrap_or(999)
}

/// Seeds built-in providers without overwriting user customizations,
/// and reads existing keys without changing the user environment.
pub fn merge_builtin_providers(cfg: &mut ProxyConfig) {
    for bp in BUILTIN_PROVIDERS {
        let env_val = get_user_env_var(bp.env_key);
        let resolved_key = if !env_val.is_empty() {
            env_val
        } else {
            bp.default_key.to_string()
        };

        if let Some(existing) = cfg.providers.get_mut(bp.id) {
            if existing.sub.is_empty() {
                existing.sub = bp.sub.to_string();
            }
            if existing.env_key.is_empty() {
                existing.env_key = bp.env_key.to_string();
            }
            if existing.accent.is_empty() {
                existing.accent = bp.accent.to_string();
            }
            if existing.default_model.is_empty() && !bp.default_model.is_empty() {
                existing.default_model = bp.default_model.to_string();
            }
            if existing.keys.is_empty()
                && !resolved_key.is_empty()
                && crate::config::normalize_base_url(&existing.base_url)
                    == crate::config::normalize_base_url(bp.base_url)
            {
                existing.keys.push(resolved_key);
            }
            for (hk, hv) in bp.headers {
                existing
                    .extra_headers
                    .entry((*hk).to_string())
                    .or_insert_with(|| (*hv).to_string());
            }
        } else {
            let mut extra_headers = BTreeMap::new();
            for (hk, hv) in bp.headers {
                extra_headers.insert((*hk).to_string(), (*hv).to_string());
            }
            let mut keys = Vec::new();
            if !resolved_key.is_empty() {
                keys.push(resolved_key);
            }
            cfg.providers.insert(
                bp.id.to_string(),
                ProviderEntry {
                    name: bp.name.to_string(),
                    sub: bp.sub.to_string(),
                    base_url: bp.base_url.to_string(),
                    env_key: bp.env_key.to_string(),
                    accent: bp.accent.to_string(),
                    keys,
                    default_model: bp.default_model.to_string(),
                    fallback_model: String::new(),
                    extra_headers,
                    protocol: "auto".to_string(),
                    mirror_urls: Vec::new(),
                    agents_md: Default::default(),
                    model_agents_md: Default::default(),
                    user_agent: String::new(),
                    stealth_mode: true,
                    session_filter_mode: String::new(),
                    decacher_mode: String::new(),
                    stealth_pin_key: true,
                    stealth_skip_probes: true,
                    stealth_protocol_retry: false,
                },
            );
        }
    }
}
