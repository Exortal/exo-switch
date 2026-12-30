//! Ready-made vendor addresses for the Add Provider form. The list is adapted from
//! CC Switch (see THIRD_PARTY_NOTICES.md), without its referral links.

use axum::http::header;
use axum::response::IntoResponse;

const PRESETS: &str = include_str!("../ui/presets.json");

pub async fn list() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        PRESETS,
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::{normalize_base_url, slugify_provider_id};
    use std::collections::HashSet;

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Preset {
        pub id: String,
        pub name: String,
        pub group: String,
        pub base_url: String,
        pub protocol: String,
        pub env_key: String,
        pub model: String,
        pub website: String,
        /// A local gateway that gives out its own keys.
        #[serde(default)]
        pub own_key: bool,
    }

    pub fn all() -> Vec<Preset> {
        serde_json::from_str(PRESETS).unwrap()
    }

    #[test]
    fn no_two_presets_would_overwrite_each_other() {
        let presets = all();
        assert!(presets.len() > 50);
        let distinct =
            |of: fn(&Preset) -> String| presets.iter().map(of).collect::<HashSet<_>>().len();
        assert_eq!(distinct(|p| p.id.clone()), presets.len());
        assert_eq!(distinct(|p| p.env_key.clone()), presets.len());
        assert_eq!(distinct(|p| p.base_url.clone()), presets.len());
        assert_eq!(distinct(|p| slugify_provider_id(&p.name)), presets.len());
    }

    #[test]
    fn native_and_compatibility_paths_match_the_service() {
        let list = all();
        for (id, base, protocol) in [
            (
                "gemini",
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini",
            ),
            (
                "deepseek",
                "https://api.deepseek.com/v1",
                "chat_completions",
            ),
            (
                "deepinfra",
                "https://api.deepinfra.com/v1/openai",
                "responses",
            ),
            (
                "vercel",
                "https://ai-gateway.vercel.sh/codex/v1",
                "responses",
            ),
            ("llamacpp", "http://127.0.0.1:9931/v1", "responses"),
        ] {
            let item = list.iter().find(|p| p.id == id).unwrap();
            assert_eq!(item.base_url, base);
            assert_eq!(item.protocol, protocol);
        }
    }

    #[test]
    fn every_preset_is_complete_and_safe() {
        for p in all() {
            let local = p.group == "On this PC";
            assert_eq!(normalize_base_url(&p.base_url), p.base_url, "{}", p.id);
            assert_eq!(p.base_url.starts_with("http://"), local, "{}", p.id);
            assert!(local || p.base_url.starts_with("https://"), "{}", p.id);
            assert!(
                local || !p.own_key,
                "{}: every hosted vendor needs a key anyway",
                p.id
            );
            assert!(p.website.starts_with("https://"), "{}", p.id);
            for url in [&p.base_url, &p.website] {
                let clean = !url.contains(['?', '#', '@', ' ']) && !url.contains("YOUR_");
                assert!(clean, "{}: {url} has tracking or a gap to fill in", p.id);
            }
            assert!(
                ["Model makers", "Coding plans", "Hosts", "On this PC"].contains(&p.group.as_str())
            );
            assert!(["responses", "chat_completions", "anthropic", "gemini"]
                .contains(&p.protocol.as_str()));
            assert_eq!(p.model.trim(), p.model, "{}", p.id);
            // Its own variable, so saving can't replace a key another program uses.
            assert!(p.env_key.starts_with("EXO_"), "{}", p.id);
        }
    }
}
