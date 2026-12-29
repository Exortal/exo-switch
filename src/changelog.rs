//! Release notes for the dashboard: the notes shipped with this build, plus
//! anything published on GitHub Releases for the configured repository.

use serde::Serialize;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::updater::{is_valid_repo_slug, parse_semver, APP_VERSION, BUILD_NAME};

const BUNDLED: &str = include_str!("../CHANGELOG.md");
const FRESH_FOR: Duration = Duration::from_secs(15 * 60);
const MAX_ITEMS: usize = 40;

#[derive(Debug, Clone, Serialize, PartialEq)]
struct Section {
    title: String,
    items: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Release {
    version: String,
    date: String,
    title: String,
    summary: String,
    sections: Vec<Section>,
    url: String,
}

fn bundled() -> Vec<Release> {
    BUNDLED
        .split("\n## ")
        .skip(1)
        .filter_map(|block| {
            let (head, body) = block.split_once('\n')?;
            let mut head = head.splitn(3, '|').map(str::trim);
            let version = head.next()?.trim_start_matches('v').to_string();
            let date = head.next()?.to_string();
            let title = head.next()?.to_string();
            let (summary, sections) = parse_notes(body);
            Some(Release {
                version,
                date,
                title,
                summary,
                sections,
                url: String::new(),
            })
        })
        .collect()
}

/// Reads a release body: first plain paragraph, then headings with bullets or
/// table rows. Anything else (badges, HTML, code) is left out.
fn parse_notes(body: &str) -> (String, Vec<Section>) {
    let mut summary = String::new();
    let mut sections: Vec<Section> = Vec::new();
    let mut in_code = false;
    let mut table_row = 0;

    for raw in body.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if !line.starts_with('|') {
            table_row = 0;
        }
        if in_code || line.is_empty() || line.starts_with('<') || line.starts_with("---") {
            continue;
        }
        if line.starts_with('#') {
            let title = plain(line.trim_start_matches('#'));
            sections.push(Section {
                title,
                items: Vec::new(),
            });
            continue;
        }
        let item = if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            plain(rest)
        } else if line.starts_with('|') {
            table_row += 1;
            // Rows 1 and 2 are the header and its separator.
            if table_row <= 2 {
                continue;
            }
            plain(line.trim_matches('|').split('|').next().unwrap_or(""))
        } else {
            let text = plain(line.trim_start_matches('>'));
            if summary.is_empty() && !text.starts_with("[!") && !text.is_empty() {
                summary = text;
            }
            continue;
        };
        if item.is_empty() {
            continue;
        }
        if sections.is_empty() {
            sections.push(Section {
                title: "Changes".into(),
                items: Vec::new(),
            });
        }
        if let Some(s) = sections.last_mut().filter(|s| s.items.len() < MAX_ITEMS) {
            s.items.push(item);
        }
    }
    sections.retain(|s| !s.items.is_empty());
    (summary, sections)
}

/// Markdown to plain text: drops emphasis marks and keeps link labels.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|mid| {
            let end = rest[open + mid..].find(')')?;
            Some((&rest[open + 1..open + mid], open + mid + end + 1))
        });
        let Some((label, end)) = link else { break };
        out.push_str(rest[..open].trim_end_matches('!'));
        out.push_str(label);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out.replace("**", "")
        .replace(['`', '*'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn from_github(v: &Value) -> Option<Release> {
    if v.get("draft").and_then(Value::as_bool) == Some(true)
        || v.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let tag = text("tag_name");
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return None;
    }
    let (summary, sections) = parse_notes(&text("body"));
    let name = text("name");
    let raw_url = text("html_url");
    let url = if raw_url.starts_with("https://") {
        raw_url
    } else {
        String::new()
    };
    Some(Release {
        title: if name.is_empty() {
            format!("Version {version}")
        } else {
            plain(&name)
        },
        version,
        date: text("published_at").chars().take(10).collect(),
        summary,
        sections,
        url,
    })
}

async fn fetch(client: &reqwest::Client, repo: &str) -> Result<Vec<Release>, &'static str> {
    let mut req = client
        .get(format!(
            "https://api.github.com/repos/{repo}/releases?per_page=20"
        ))
        .timeout(Duration::from_secs(8))
        .header("User-Agent", format!("ExoSwitch/{APP_VERSION}"))
        .header("Accept", "application/vnd.github+json");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        if !token.trim().is_empty() {
            req = req.bearer_auth(token.trim());
        }
    }
    let resp = req.send().await.map_err(|_| "offline")?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Ok(Vec::new()),
        403 | 429 => return Err("rate_limited"),
        _ => return Err("error"),
    }
    let body: Value = resp.json().await.map_err(|_| "error")?;
    Ok(body
        .as_array()
        .map(|a| a.iter().filter_map(from_github).collect())
        .unwrap_or_default())
}

/// Notes shipped with the build win over GitHub's for the same version; GitHub
/// adds the link and any release this build doesn't know about.
/// This build has a name and not a number. It comes right after the release it is based on.
fn place(version: &str) -> (u64, u64, u64) {
    parse_semver(if version == BUILD_NAME {
        APP_VERSION
    } else {
        version
    })
}

fn merge(mut ours: Vec<Release>, theirs: Vec<Release>) -> Vec<Release> {
    for r in theirs {
        match ours
            .iter_mut()
            .find(|o| parse_semver(&o.version) == parse_semver(&r.version))
        {
            Some(o) => o.url = r.url,
            None => ours.push(r),
        }
    }
    ours.sort_by_key(|r| std::cmp::Reverse(place(&r.version)));
    ours
}

pub async fn changelog(client: &reqwest::Client, repo: &str, refresh: bool) -> Value {
    type Cached = Option<(String, Instant, Vec<Release>)>;
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);

    let hit = cache
        .lock()
        .ok()
        .and_then(|c| c.clone())
        .filter(|(r, at, _)| r == repo && !refresh && at.elapsed() < FRESH_FOR);
    let (remote, status) = if let Some((_, _, list)) = hit {
        (list, "ok")
    } else if !is_valid_repo_slug(repo) {
        (Vec::new(), "not_configured")
    } else {
        match fetch(client, repo).await {
            Ok(list) => {
                if let Ok(mut c) = cache.lock() {
                    *c = Some((repo.to_string(), Instant::now(), list.clone()));
                }
                (list, "ok")
            }
            Err(e) => (Vec::new(), e),
        }
    };

    let current = parse_semver(APP_VERSION);
    let releases: Vec<Value> = merge(bundled(), remote)
        .into_iter()
        .map(|r| {
            let mut out = serde_json::to_value(&r).unwrap_or_default();
            out["installed"] = json!(r.version == BUILD_NAME);
            out["newer"] = json!(place(&r.version) > current);
            out
        })
        .collect();
    json!({ "ok": true, "current": BUILD_NAME, "repo": repo, "status": status, "releases": releases })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_notes_cover_this_version() {
        let all = bundled();
        assert_eq!(
            (all[0].version.as_str(), all[1].version.as_str()),
            (BUILD_NAME, APP_VERSION)
        );
        for r in &all {
            assert_eq!(r.date.len(), 10, "{}", r.version);
            assert!(!r.title.is_empty() && !r.summary.is_empty() && !r.sections.is_empty());
        }
    }

    #[test]
    fn github_notes_with_tables_and_html() {
        let (summary, sections) = parse_notes(
            "<div align=\"center\">\n\n# Exo\n\n**Stable** and [fast](https://x.y)\n</div>\n\n> [!IMPORTANT]\n## What Changed\n| Fix | Before |\n| :-- | :-- |\n| **Smart `x` fix** | bad |\n\n```text\n- not this\n```\n## Upgrade\n- Open **it**",
        );
        assert_eq!(summary, "Stable and fast");
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].items, ["Smart x fix"]);
        assert_eq!(sections[1].items, ["Open it"]);
    }

    #[test]
    fn newer_github_release_is_listed_first() {
        let gh = json!([
            { "tag_name": "v9.0.0", "name": "Nine", "published_at": "2027-01-01T00:00:00Z", "html_url": "javascript:alert(1)", "body": "- a" },
            { "tag_name": format!("v{APP_VERSION}"), "name": "Other title", "html_url": "https://github.com/Exortal/exo-switch/releases/tag/v2.0.3", "body": "" },
            { "tag_name": "v10.0.0", "draft": true },
            { "tag_name": "v11.0.0-rc.1", "prerelease": true }
        ]);
        let list = merge(
            bundled(),
            gh.as_array()
                .unwrap()
                .iter()
                .filter_map(from_github)
                .collect(),
        );
        assert_eq!(
            (list[0].version.as_str(), list[0].date.as_str()),
            ("9.0.0", "2027-01-01")
        );
        assert_eq!(list[0].url, "");
        assert_eq!(
            (list[1].version.as_str(), list[1].url.as_str()),
            (BUILD_NAME, "")
        );
        assert_eq!(
            list[2].url,
            "https://github.com/Exortal/exo-switch/releases/tag/v2.0.3"
        );
        assert_ne!(list[2].title, "Other title");
        assert_eq!(list.len(), bundled().len() + 1);
    }
}
