//! Finds skills, MCP servers and plugins that are already on this computer, and adds the
//! chosen ones to Exo. The originals are only read. What to add is looked up again in a
//! new scan, so the page can't make Exo read any other folder.

use super::places;
use super::servers::{self, Server};
use super::skills::{self, check_name, dir_of, is_skill, shared_dir};
use super::spec::{self, Spec};
use super::{native, Store, APPS};
use crate::app_settings::{self, look};
use crate::cc_compat::cc_switch_dir;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const DEEP: usize = 6;
const MOST_FOLDERS: usize = 40_000;
/// Values that only the program that owns the file can fill in.
const BLANKS: [&str; 5] = [
    "${input:",
    "${workspaceFolder",
    "${CLAUDE_PLUGIN_ROOT",
    "${command:",
    "${userHome",
];

struct Skill {
    name: String,
    place: String,
    dir: PathBuf,
    /// Exo's Skills page shows it already.
    listed: bool,
}

struct Found {
    name: String,
    place: String,
    spec: Spec,
    listed: bool,
    problem: Option<String>,
}

impl Found {
    fn id(&self) -> String {
        format!("{}|{}", self.place, self.name)
    }
}

/// Skill folders below `dir`. Links are followed only at the top, where apps use them.
fn walk(dir: &Path, deep: usize, left: &mut usize, out: &mut Vec<PathBuf>) {
    if is_skill(dir) {
        return out.push(dir.to_path_buf());
    }
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (Ok(kind), name) = (entry.file_type(), entry.file_name()) else {
            continue;
        };
        let skip = name == "node_modules" || name == ".git";
        let folder = kind.is_dir() || (deep == 0 && kind.is_symlink() && entry.path().is_dir());
        if !folder || skip || deep >= DEEP {
            continue;
        }
        if *left == 0 {
            return;
        }
        *left -= 1;
        walk(&entry.path(), deep + 1, left, out);
    }
}

fn changed(dir: &Path) -> std::time::SystemTime {
    let file = fs::metadata(dir.join("SKILL.md")).and_then(|m| m.modified());
    file.unwrap_or(std::time::UNIX_EPOCH)
}

/// Every skill once for each place. Of several versions, only the newest.
fn skills_here() -> Vec<Skill> {
    let listed: BTreeSet<String> = std::iter::once(shared_dir())
        .chain(APPS.iter().map(|(app, _)| dir_of(app)))
        .flat_map(|dir| {
            skills::names_in(&dir)
                .unwrap_or_default()
                .into_iter()
                .map(move |name| (dir.join(&name), name))
        })
        .filter(|(dir, _)| is_skill(dir))
        .map(|(_, name)| name)
        .collect();
    let mut all: BTreeMap<(String, String), PathBuf> = BTreeMap::new();
    let mut left = MOST_FOLDERS;
    for (place, folder) in places::skill_folders() {
        let mut dirs = Vec::new();
        walk(&folder, 0, &mut left, &mut dirs);
        for dir in dirs {
            let Some(name) = dir
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| check_name(n).is_ok())
            else {
                continue;
            };
            let kept = all
                .entry((name.to_string(), place.clone()))
                .or_insert_with(|| dir.clone());
            if changed(&dir) > changed(kept) {
                *kept = dir;
            }
        }
    }
    let skill = |((name, place), dir): ((String, String), PathBuf)| Skill {
        listed: listed.contains(&name),
        name,
        place,
        dir,
    };
    all.into_iter().map(skill).collect()
}

/// CC Switch keeps its servers in its database.
fn cc_switch_servers() -> Result<Vec<(String, Value)>, String> {
    let file = cc_switch_dir().join("cc-switch.db");
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let read = || -> rusqlite::Result<Vec<(String, Value)>> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(&file, flags)?;
        // Older versions don't have the table.
        if !db
            .prepare("SELECT 1 FROM sqlite_master WHERE name = 'mcp_servers'")?
            .exists([])?
        {
            return Ok(Vec::new());
        }
        let mut rows = db.prepare("SELECT name, server_config FROM mcp_servers ORDER BY name")?;
        let rows = rows.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let parsed = rows.map(|row| {
            row.map(|(name, text)| (name, serde_json::from_str(&text).unwrap_or_default()))
        });
        parsed.collect()
    };
    read().map_err(|_| "Exo can't read CC Switch's servers.".to_string())
}

fn blank(spec: &Spec) -> Option<String> {
    let text = serde_json::to_string(spec).unwrap_or_default();
    BLANKS
        .iter()
        .any(|b| text.contains(b))
        .then(|| "Only works in the program it is from".to_string())
}

/// All servers, and what couldn't be read.
fn servers_here(store: &Store) -> (Vec<Found>, Vec<String>) {
    let (mut all, mut problems) = (Vec::<Found>::new(), Vec::new());
    let mut add = |place: &str, name: &str, spec: Option<Spec>| {
        let Some(spec) = spec else { return };
        let problem = spec::check_name(name)
            .and_then(|()| spec.check())
            .err()
            .or_else(|| blank(&spec));
        let found = Found {
            name: name.into(),
            place: place.into(),
            listed: servers::knows(store, name),
            spec,
            problem,
        };
        if !all.iter().any(|f| f.id() == found.id()) {
            all.push(found);
        }
    };
    let entry = |value: &Value| value.as_object().and_then(Spec::parse);
    let own = look(|draft| {
        APPS.iter()
            .map(|(app, name)| (*name, native::found(draft, app)))
            .collect::<Vec<_>>()
    });
    for (place, found) in own {
        match found {
            Ok(found) => found
                .into_iter()
                .for_each(|(name, spec)| add(place, &name, Some(spec))),
            Err(_) => problems.push(format!("Exo can't read {place}'s file.")),
        }
    }
    match cc_switch_servers() {
        Ok(rows) => rows
            .iter()
            .for_each(|(name, value)| add("CC Switch", name, entry(value))),
        Err(problem) => problems.push(problem),
    }
    for (place, file, key) in places::server_files() {
        match places::read_json(&file) {
            Ok(doc) => {
                let servers = doc
                    .get(key)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                servers
                    .iter()
                    .for_each(|(name, value)| add(&place, name, entry(value)));
            }
            Err(problem) => problems.push(problem),
        }
    }
    for (place, servers) in places::claude_project_servers() {
        let servers: Map<String, Value> = servers;
        servers
            .iter()
            .for_each(|(name, value)| add(&place, name, entry(value)));
    }
    (all, problems)
}

/// The program or address, without anything that could be a key.
fn reach(spec: &Spec) -> String {
    match spec {
        Spec::Stdio { command, .. } => command.clone(),
        Spec::Http { url, .. } | Spec::Sse { url, .. } => reqwest::Url::parse(url).map_or_else(
            |_| String::new(),
            |u| {
                format!(
                    "{}://{}{}",
                    u.scheme(),
                    u.host_str().unwrap_or_default(),
                    u.path()
                )
            },
        ),
    }
}

pub fn scan() -> Result<Value, String> {
    let store = look(Store::load)?;
    let (servers, problems) = servers_here(&store);
    let skills = skills_here();
    let skill = |s: &Skill| {
        // Texts are only read for what the page shows.
        let about = if s.listed {
            String::new()
        } else {
            skills::describe(&s.dir)
        };
        json!({ "id": s.dir.to_string_lossy(), "name": s.name, "place": s.place, "about": about, "listed": s.listed })
    };
    let server = |f: &Found| {
        json!({ "id": f.id(), "name": f.name, "place": f.place, "about": reach(&f.spec),
            "listed": f.listed, "problem": f.problem })
    };
    let plugins = places::plugins()
        .into_iter()
        .map(|(app, name)| json!({ "app": app, "name": name }));
    Ok(json!({
        "ok": true,
        "skills": skills.iter().map(skill).collect::<Vec<_>>(),
        "servers": servers.iter().map(server).collect::<Vec<_>>(),
        "plugins": plugins.collect::<Vec<_>>(),
        "problems": problems,
    }))
}

fn add_servers(ids: &[String]) -> Result<(usize, Vec<String>), String> {
    if ids.is_empty() {
        return Ok((0, Vec::new()));
    }
    let (here, _) = servers_here(&look(Store::load)?);
    let (mut added, mut problems) = (0, Vec::new());
    app_settings::change(app_settings::SHARED, |draft| {
        let mut store = Store::load(draft)?;
        for id in ids {
            let Some(found) = here.iter().find(|f| f.id() == *id) else {
                problems.push("A server isn't there any more.".to_string());
                continue;
            };
            if let Some(problem) = &found.problem {
                problems.push(format!("{}: {problem}", found.name));
            } else if servers::knows(&store, &found.name) {
                problems.push(format!("There is a server called {} already.", found.name));
            } else {
                // The app it is from has it already, so it is on there.
                let from = APPS.iter().filter(|(_, name)| *name == found.place);
                let apps = from.map(|(app, _)| app.to_string()).collect();
                store.servers.push(Server {
                    name: found.name.clone(),
                    spec: found.spec.clone(),
                    apps,
                });
                added += 1;
            }
        }
        store.save(draft)?;
        Ok(format!("Added {added} from this computer"))
    })?;
    Ok((added, problems))
}

fn add_skills(ids: &[String]) -> (usize, Vec<String>) {
    let here = if ids.is_empty() {
        Vec::new()
    } else {
        skills_here()
    };
    let _guard = skills::one_at_a_time();
    let (mut added, mut problems) = (0, Vec::new());
    for id in ids {
        let Some(skill) = here.iter().find(|s| s.dir.to_string_lossy() == *id) else {
            problems.push("A skill isn't there any more.".to_string());
            continue;
        };
        let taken = is_skill(&shared_dir().join(&skill.name));
        let done = if taken {
            Err(format!(
                "There is a shared skill called {} already.",
                skill.name
            ))
        } else {
            skills::copy_in(&skill.name, &skill.dir)
        };
        match done {
            Ok(()) => added += 1,
            Err(problem) => problems.push(problem),
        }
    }
    (added, problems)
}

/// Adds what was chosen. One that doesn't work doesn't stop the others.
pub fn add(skill_ids: &[String], server_ids: &[String]) -> Result<String, String> {
    if skill_ids.is_empty() && server_ids.is_empty() {
        return Err("Nothing was chosen.".to_string());
    }
    let (servers, mut problems) = add_servers(server_ids)?;
    let (skills, more) = add_skills(skill_ids);
    problems.extend(more);
    let many = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let done = [(skills, "skill"), (servers, "server")]
        .into_iter()
        .filter(|(n, _)| *n > 0);
    let done = done
        .map(|(n, what)| many(n, what))
        .collect::<Vec<_>>()
        .join(" and ");
    match (done.is_empty(), problems.as_slice()) {
        (true, [first, ..]) => Err(first.clone()),
        (_, []) => Ok(format!(
            "Added {done}. Now tick the apps that should have them"
        )),
        (_, [first, ..]) => Ok(format!(
            "Added {done}. {} left out: {first}",
            problems.len()
        )),
    }
}
