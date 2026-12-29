//! Pi calls them packages. They come from npm, and Pi has no command to switch one
//! off, so Exo empties the lists of what it may load, and keeps the old lists.

use super::read::{or, text, Plugin};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::time::Duration;

const SEARCH: &str = "https://registry.npmjs.org/-/v1/search";
const PAGE: usize = 250;
const MOST: usize = 2000;
const PARTS: [&str; 4] = ["extensions", "skills", "prompts", "themes"];
const KEPT: &str = "exoFilters";
/// CC Switch's name for the same thing.
const KEPT_CC: &str = "ccSwitchFilters";

/// `(source, folder)` for the user's own packages. An error when this isn't Pi's list.
pub fn parse_list(out: &str) -> Result<Vec<(String, String)>, String> {
    let (mut known, mut mine) = (false, false);
    let mut all: Vec<(String, String)> = Vec::new();
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let content = line.trim();
        if !line.starts_with([' ', '\t']) {
            mine = content == "User packages:";
            known |= mine || matches!(content, "Project packages:" | "No packages installed.");
        } else if mine && line.starts_with("    ") {
            if let Some(last) = all.last_mut().filter(|l| l.1.is_empty()) {
                last.1 = content.to_string();
            }
        } else if mine {
            all.push((
                content
                    .strip_suffix(" (filtered)")
                    .unwrap_or(content)
                    .to_string(),
                String::new(),
            ));
        }
    }
    known
        .then_some(all)
        .ok_or_else(|| "The command \"pi\" on this computer isn't the Pi coding agent.".to_string())
}

fn source_of(package: &Value) -> &str {
    package
        .as_str()
        .or_else(|| package["source"].as_str())
        .unwrap_or_default()
}

fn is_off(package: &Value) -> bool {
    PARTS.iter().all(|k| {
        package
            .get(k)
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    })
}

/// `npm:@scope/name@1.2` without the version.
fn without_version(source: &str) -> Option<String> {
    let name = source.strip_prefix("npm:")?;
    let end = name.get(1..)?.find('@').map_or(name.len(), |at| at + 1);
    Some(format!("npm:{}", &name[..end]))
}

pub fn installed(listed: Vec<(String, String)>, settings: &Value) -> Vec<Plugin> {
    let packages = settings["packages"].as_array().cloned().unwrap_or_default();
    let each = |(id, dir): (String, String)| {
        let file =
            std::fs::read_to_string(Path::new(&dir).join("package.json")).unwrap_or_default();
        let about: Value =
            serde_json::from_str(file.trim_start_matches('\u{feff}')).unwrap_or_default();
        Plugin {
            name: or(text(&about, "name"), || id.clone()),
            version: text(&about, "version"),
            about: text(&about, "description"),
            on: !packages.iter().any(|p| source_of(p) == id && is_off(p)),
            also: without_version(&id)
                .filter(|plain| *plain != id)
                .unwrap_or_default(),
            removable: true,
            installable: true,
            id,
            ..Default::default()
        }
    };
    listed.into_iter().map(each).collect()
}

/// Pi's settings with one package switched. `None` when there is nothing to change.
pub fn switch(doc: &mut Map<String, Value>, id: &str, on: bool) -> Result<bool, String> {
    let packages = doc.get_mut("packages").and_then(Value::as_array_mut);
    let package = packages.and_then(|p| p.iter_mut().find(|p| source_of(p) == id));
    let package = package.ok_or_else(|| format!("Pi has no package {id}."))?;
    if is_off(package) != on {
        return Ok(false);
    }
    let mut map = package
        .as_object()
        .cloned()
        .unwrap_or_else(|| Map::from_iter([("source".into(), json!(id))]));
    let old: Map<String, Value> = PARTS
        .iter()
        .filter_map(|k| Some((k.to_string(), map.shift_remove(*k)?)))
        .collect();
    let kept = [KEPT, KEPT_CC]
        .map(|k| map.shift_remove(k))
        .into_iter()
        .flatten()
        .next();
    if on {
        map.extend(
            kept.and_then(|k| k.as_object().cloned())
                .unwrap_or_default(),
        );
    } else {
        map.extend(PARTS.iter().map(|k| (k.to_string(), json!([]))));
        if !old.is_empty() {
            map.insert(KEPT.into(), Value::Object(old));
        }
    }
    *package = if map.len() == 1 {
        json!(id)
    } else {
        Value::Object(map)
    };
    Ok(true)
}

pub fn found(page: &Value) -> Vec<Plugin> {
    let each = |item: &Value| {
        let package = &item["package"];
        let name = text(package, "name");
        (!name.is_empty()).then(|| Plugin {
            id: format!("npm:{name}"),
            version: text(package, "version"),
            about: text(package, "description"),
            market: "npm".into(),
            removable: true,
            installable: true,
            name,
            ..Default::default()
        })
    };
    page["objects"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(each)
        .collect()
}

pub async fn catalog() -> Result<Vec<Plugin>, String> {
    let problem = |e: reqwest::Error| format!("Exo couldn't search npm: {}.", e.without_url());
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(30))
        .user_agent("exo-switch");
    let client = client.build().map_err(problem)?;
    let mut all: Vec<Plugin> = Vec::new();
    for from in (0..MOST).step_by(PAGE) {
        let (size, from) = (PAGE.to_string(), from.to_string());
        let query = [
            ("text", "keywords:pi-package"),
            ("size", &size),
            ("from", &from),
        ];
        let answer = client
            .get(SEARCH)
            .query(&query)
            .send()
            .await
            .and_then(|a| a.error_for_status());
        let page = crate::reply::json(answer.map_err(problem)?, 4 << 20)
            .await
            .ok_or("Exo couldn't read the npm catalog page.")?;
        let more = found(&page);
        let last = more.len() < PAGE;
        all.extend(
            more.into_iter()
                .filter(|p| !all.iter().any(|a| a.id == p.id))
                .collect::<Vec<_>>(),
        );
        if last {
            break;
        }
    }
    Ok(all)
}
