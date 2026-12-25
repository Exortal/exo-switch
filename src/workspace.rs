//! Only the Codex user configuration and named skill manifests are editable.
//! Never accept a root path or return the rest of config.toml to the browser.
use axum::{http::header, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use toml_edit::DocumentMut;
use uuid::Uuid;

const LIMIT: u64 = 1024 * 1024;
static WRITER: Mutex<()> = Mutex::new(());

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Agents,
    Override,
    Mcp,
    Skill,
    SharedSkill,
}
#[derive(Deserialize)]
pub struct Request {
    kind: Kind,
    name: Option<String>,
    content: Option<String>,
    original: Option<String>,
}

fn regular(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err("Linked paths are read-only.".into());
                }
            }
            if meta.is_symlink() {
                return Err("Linked paths are read-only.".into());
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !matches!(
            s.to_ascii_uppercase().as_str(),
            "CON" | "PRN" | "AUX" | "NUL"
        )
        && !(s.len() == 4
            && s.ends_with(|c: char| c.is_ascii_digit())
            && matches!(s[..3].to_ascii_uppercase().as_str(), "COM" | "LPT"))
}

fn load(path: &Path) -> Result<String, String> {
    if !regular(path)? {
        return Ok(String::new());
    }
    let mut content = String::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(LIMIT + 1)
        .read_to_string(&mut content)
        .map_err(|e| e.to_string())?;
    if content.len() as u64 > LIMIT {
        return Err("File is larger than 1 MiB.".into());
    }
    Ok(content)
}

fn document(raw: &str) -> Result<DocumentMut, String> {
    raw.trim_start_matches('\u{feff}')
        .parse()
        .map_err(|_: toml_edit::TomlError| "Invalid TOML. Check the server definitions.".to_owned())
}

fn mcp_only(doc: &DocumentMut) -> DocumentMut {
    let mut section = DocumentMut::new();
    if let Some(item) = doc.get("mcp_servers") {
        section["mcp_servers"] = item.clone()
    }
    section
}

fn merge_mcp(full: &str, snippet: &str) -> Result<String, String> {
    let mut doc = document(full)?;
    let mut section = document(snippet)?;
    if section.iter().any(|(key, _)| key != "mcp_servers") {
        return Err("Only [mcp_servers.name] tables are allowed.".into());
    }
    if let Some(item) = section.remove("mcp_servers") {
        let servers = item
            .as_table_like()
            .ok_or("Expected a table of MCP servers.")?;
        for (_, server) in servers.iter() {
            let fields = server
                .as_table_like()
                .ok_or("Expected an MCP server table.")?;
            let valid = |k: &str| {
                fields
                    .get(k)
                    .and_then(|v| v.as_str())
                    .is_some_and(|v| !v.trim().is_empty())
            };
            if valid("command") == valid("url") {
                return Err("Give each server either a command or a URL.".into());
            }
        }
        doc["mcp_servers"] = item;
    } else {
        doc.remove("mcp_servers");
    }
    let text = doc.to_string();
    document(&text)?;
    Ok(text)
}

fn save(path: &Path, before: &str, after: &str) -> Result<Option<PathBuf>, String> {
    if after.len() as u64 > LIMIT {
        return Err("File is larger than 1 MiB.".into());
    }
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let existing = regular(path)?;
    if before == after {
        return Ok(None);
    }
    let id = Uuid::new_v4();
    let temp = dir.join(format!(".exo-{id}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write = |file: &Path, content: &str| -> io::Result<()> {
        let mut f = options.open(file)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()
    };
    let mut backup = None;
    if existing {
        let bak = path.with_extension(format!("{id}.bak"));
        write(&bak, before).map_err(|e| e.to_string())?;
        backup = Some(bak);
    }
    write(&temp, after).map_err(|e| e.to_string())?;
    let result = if load(path).as_deref() != Ok(before) || regular(path)? != existing {
        Err("File changed. Reload before saving.".to_string())
    } else {
        fs::rename(&temp, path).map_err(|e| e.to_string())
    };
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map(|_| backup)
}

fn handle(codex: &Path, shared: &Path, req: Request) -> Result<Value, String> {
    let _lock = WRITER.lock().map_err(|_| "Editor unavailable")?;
    let kind = req.kind;
    let root = if kind == Kind::SharedSkill {
        shared
    } else {
        codex
    };
    regular(root)?;
    let path = match kind {
        Kind::Agents => root.join("AGENTS.md"),
        Kind::Override => root.join("AGENTS.override.md"),
        Kind::Mcp => root.join("config.toml"),
        Kind::SharedSkill | Kind::Skill => {
            let dir = root.join("skills");
            let exists = regular(&dir)?;
            let Some(name) = req.name else {
                let mut names = vec![];
                if exists {
                    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                        let entry = entry.map_err(|e| e.to_string())?;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if valid_name(&name)
                            && regular(&entry.path()).unwrap_or(false)
                            && entry.path().join("SKILL.md").is_file()
                        {
                            names.push(name);
                        }
                    }
                }
                names.sort();
                return Ok(json!({"ok":true,"skills":names}));
            };
            if !valid_name(&name) {
                return Err("Use letters, digits, underscores or hyphens in a skill name.".into());
            }
            regular(&dir.join(&name))?;
            dir.join(name).join("SKILL.md")
        }
    };
    let before = load(&path)?;
    let visible = if kind == Kind::Mcp {
        mcp_only(&document(&before)?).to_string()
    } else {
        before.clone()
    };
    let Some(content) = req.content else {
        return Ok(json!({"ok":true,"content":visible,"path":path}));
    };
    if req.original.as_deref() != Some(visible.as_str()) {
        return Err("File changed. Reload before saving.".into());
    }
    if matches!(kind, Kind::Skill | Kind::SharedSkill) {
        let normalized = content.replace("\r\n", "\n");
        let meta = normalized
            .strip_prefix("---\n")
            .and_then(|v| v.split_once("\n---"))
            .map(|v| v.0)
            .ok_or("Include skill front matter.")?;
        if !["name:", "description:"].iter().all(|k| {
            meta.lines()
                .any(|line| line.strip_prefix(k).is_some_and(|v| !v.trim().is_empty()))
        }) {
            return Err("Skill front matter needs a name and description.".into());
        }
    }
    let after = if kind == Kind::Mcp {
        merge_mcp(&before, &content)?
    } else {
        content
    };
    let backup = save(&path, &before, &after)?;
    let visible = if kind == Kind::Mcp {
        mcp_only(&document(&after)?).to_string()
    } else {
        after
    };
    Ok(json!({"ok":true,"backup":backup,"content":visible,"path":path}))
}

pub async fn edit(
    Json(req): Json<Request>,
) -> ([(header::HeaderName, &'static str); 1], Json<Value>) {
    let result = tokio::task::spawn_blocking(move || {
        handle(
            crate::config::codex_config_path().parent().unwrap(),
            &crate::config::home_dir().join(".agents"),
            req,
        )
    })
    .await
    .unwrap_or_else(|_| Err("Editor unavailable.".into()));
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(result.unwrap_or_else(|message| json!({"ok":false,"message":message}))),
    )
}

fn scan_root(
    root: &Path,
    entries: &mut Vec<String>,
    skills: &mut usize,
    agents: &mut usize,
    mcp: &mut usize,
) {
    for name in ["AGENTS.md", "AGENTS.override.md"] {
        if root.join(name).is_file() {
            *agents += 1;
            entries.push(name.to_string());
        }
    }
    if root.join("config.toml").is_file() {
        *mcp += 1;
        entries.push("config.toml".to_string());
    }
    let skill_dir = root.join("skills");
    if skill_dir.is_dir() {
        *skills += 1;
        if let Ok(items) = fs::read_dir(skill_dir) {
            for item in items.flatten() {
                let path = item.path();
                if path.is_dir() && path.join("SKILL.md").is_file() {
                    if let Some(name) = item.file_name().to_str() {
                        entries.push(format!("skills/{name}/SKILL.md"));
                    }
                }
            }
        }
    }
}

pub async fn manifest() -> Json<Value> {
    let result = tokio::task::spawn_blocking(|| {
        let codex = crate::config::codex_config_path().parent().unwrap().to_owned();
        let shared = crate::config::home_dir().join(".agents");
        let mut entries = Vec::new();
        let mut skills = 0;
        let mut agents = 0;
        let mut mcp = 0;
        scan_root(&codex, &mut entries, &mut skills, &mut agents, &mut mcp);
        scan_root(&shared, &mut entries, &mut skills, &mut agents, &mut mcp);
        entries.sort();
        json!({"ok":true,"agents_md":agents,"mcp_configs":mcp,"skills_directories":skills,"entries":entries})
    }).await;
    Json(result.unwrap_or_else(|_| json!({"ok":false,"message":"Workspace scan failed."})))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_editor_preserves_unrelated_settings_and_comments() {
        let before="# keep\nmodel = 'demo'\n[mcp_servers.old]\ncommand = 'local'\n[projects]\nname = 'preserved'\n";
        let visible = mcp_only(&document(before).unwrap()).to_string();
        assert!(!visible.contains("preserved"));
        let merged = merge_mcp(
            before,
            "[mcp_servers.new]\nurl = 'http://localhost'\nenabled = false",
        )
        .unwrap();
        assert!(
            merged.contains("# keep") && merged.contains("preserved") && !merged.contains(".old")
        );
        assert!(merge_mcp(before, "model = 'another'").is_err());
        assert!(merge_mcp(before, "[mcp_servers.x]\ncommand='a'\nurl='b'").is_err());
    }

    #[test]
    fn skill_paths_and_stale_writes_are_rejected() {
        for path in ["../x", "C:\\outside", "CON", "..", "a/b", "com1", ".system"] {
            assert!(!valid_name(path))
        }
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let request = |value: &str, original: &str| Request {
            kind: Kind::Agents,
            name: None,
            content: Some(value.into()),
            original: Some(original.into()),
        };
        handle(&root, &root, request("one", "")).unwrap();
        assert!(handle(&root, &root, request("stale", "")).is_err());
        let res = handle(&root, &root, request("two", "one")).unwrap();
        assert_eq!(
            fs::read_to_string(res["backup"].as_str().unwrap()).unwrap(),
            "one"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
