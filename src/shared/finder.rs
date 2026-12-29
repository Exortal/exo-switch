//! Finds skills online and installs them as shared skills: from GitHub repositories
//! the user keeps in a list, and from the public directory at skills.sh.

use super::archive::{fetch, files_of, skills_in, Files, Found, Item, Source};
use super::skills::{self, check_name, is_skill, one_at_a_time, set_aside, shared_dir};
use super::{app_name, APPS};
use crate::config::{atomic_write_file, data_dir};
use crate::updater::sha256_hex;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The same places CC Switch starts with.
const FIRST_SOURCES: [&str; 4] = [
    "anthropics/skills",
    "ComposioHQ/awesome-claude-skills",
    "cexll/myclaude",
    "JimLiu/baoyu-skills",
];
const DIRECTORY: &str = "https://skills.sh/api/search";
const RESULTS: &str = "100";
const AT_ONCE: usize = 4;

/// Where an installed skill came from, and what it looked like then.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub source: String,
    pub path: String,
    hash: String,
}

/// Kept in `skill_finder.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    sources: Vec<String>,
    installed: BTreeMap<String, Origin>,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            sources: FIRST_SOURCES.map(str::to_string).to_vec(),
            installed: BTreeMap::new(),
        }
    }
}

fn kept_path() -> PathBuf {
    data_dir().join("skill_finder.json")
}

fn load() -> Result<Kept, String> {
    let path = kept_path();
    skills::check_storage(&path)?;
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("Exo can't read {}: {e}.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
        Err(e) => Err(format!("Exo can't read {}: {e}.", path.display())),
    }
}

/// Call with the lock held, so two changes can't undo each other.
fn save(kept: &Kept) -> Result<(), String> {
    skills::check_storage(&kept_path())?;
    let text = serde_json::to_vec_pretty(kept).map_err(|e| e.to_string())?;
    atomic_write_file(&kept_path(), &text)
}

pub fn origins() -> Result<BTreeMap<String, String>, String> {
    Ok(load()?
        .installed
        .into_iter()
        .map(|(name, o)| (name, o.source))
        .collect())
}

/// Call with the lock held.
pub fn forget(name: &str) -> Result<(), String> {
    let mut kept = load()?;
    if kept.installed.remove(name).is_none() {
        return Ok(());
    }
    save(&kept)
}

pub fn add_source(text: &str) -> Result<String, String> {
    let id = Source::parse(text)?.id();
    let _guard = one_at_a_time();
    let mut kept = load()?;
    if kept.sources.iter().any(|s| s.eq_ignore_ascii_case(&id)) {
        return Err(format!("{id} is in the list already."));
    }
    kept.sources.push(id.clone());
    save(&kept)?;
    Ok(format!("Added {id}"))
}

/// Skills that were installed from it stay.
pub fn remove_source(id: &str) -> Result<String, String> {
    let _guard = one_at_a_time();
    let mut kept = load()?;
    let before = kept.sources.len();
    kept.sources.retain(|s| s != id);
    if kept.sources.len() == before {
        return Err(format!("{id} isn't in the list."));
    }
    save(&kept)?;
    Ok(format!(
        "Removed {id} from the list. Skills installed from it stay."
    ))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err("Something went wrong in Exo.".to_string()))
}

/// `yes` when it is installed, `other` when a different skill has its name.
fn have(kept: &Kept, name: &str, source: &str, path: Option<&str>) -> Option<&'static str> {
    if !is_skill(&shared_dir().join(name)) {
        return None;
    }
    let same = kept
        .installed
        .get(name)
        .is_some_and(|o| o.source.eq_ignore_ascii_case(source) && path.is_none_or(|p| p == o.path));
    Some(if same { "yes" } else { "other" })
}

fn row(kept: &Kept, source: &Source, found: &Found) -> Value {
    let (name, id) = (found.name(source), source.id());
    json!({ "name": name, "about": found.about, "source": id, "path": found.path,
        "page": source.page(&found.path), "have": have(kept, &name, &id, Some(&found.path)) })
}

pub fn sources() -> Result<Value, String> {
    Ok(json!({ "ok": true, "sources": load()?.sources }))
}

/// Everything in the listed repositories, or in one of them, so that the page can show
/// each as soon as it is there. One that can't be read doesn't hide the others.
pub async fn browse(again: bool, only: Option<String>) -> Result<Value, String> {
    let kept = blocking(load).await?;
    let wanted = |id: &String| only.as_ref().is_none_or(|o| o == id);
    let looks = kept
        .sources
        .clone()
        .into_iter()
        .filter(wanted)
        .map(|id| async move {
            let found = look(&id, again).await;
            (id, found)
        });
    let mut looked: Vec<_> = futures_util::stream::iter(looks)
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    looked.sort_by_key(|(id, _)| kept.sources.iter().position(|s| s == id));
    let (mut sources, mut rows) = (Vec::new(), Vec::new());
    for (id, found) in looked {
        match found {
            Ok((source, found)) => {
                sources.push(json!({ "id": id, "count": found.len() }));
                rows.extend(found.iter().map(|f| row(&kept, &source, f)));
            }
            Err(why) => sources.push(json!({ "id": id, "count": 0, "problem": why })),
        }
    }
    Ok(json!({ "ok": true, "sources": sources, "skills": rows }))
}

async fn look(id: &str, again: bool) -> Result<(Source, Vec<Found>), String> {
    let source = Source::parse(id)?;
    let file = fetch(&source, again).await?;
    blocking(move || skills_in(&file, &source).map(|found| (source, found))).await
}

#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "skillId")]
    skill: String,
    source: String,
    #[serde(default)]
    installs: u64,
}

/// What skills.sh found, without anything that isn't on GitHub.
pub fn directory_rows(answer: &Value) -> Result<Vec<Value>, String> {
    let kept = load()?;
    let listed = answer["skills"]
        .as_array()
        .ok_or("skills.sh gave an answer Exo can't read.")?;
    let rows = listed.iter().filter_map(|item| {
        let item: Listed = serde_json::from_value(item.clone()).ok()?;
        let source = Source::parse(&item.source).ok()?;
        check_name(&item.skill).ok()?;
        Some(
            json!({ "name": item.skill, "about": "", "source": source.id(), "path": null,
            "installs": item.installs, "page": source.directory_page(&item.skill)?,
            "have": have(&kept, &item.skill, &source.id(), None) }),
        )
    });
    Ok(rows.collect())
}

pub async fn search(words: &str) -> Result<Value, String> {
    let words = words.trim();
    if words.chars().count() < 2 {
        return Err("Type at least two letters.".to_string());
    }
    let problem =
        |e: reqwest::Error| format!("Exo couldn't search skills.sh: {}.", e.without_url());
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent("exo-switch");
    let client = client.build().map_err(problem)?;
    let sent = client
        .get(DIRECTORY)
        .query(&[("q", words), ("limit", RESULTS)])
        .send()
        .await;
    let answer = sent.and_then(|a| a.error_for_status()).map_err(problem)?;
    let text = crate::probe::bounded_text(answer, 2 << 20)
        .await
        .map_err(|_| "The skills.sh response was incomplete or too large.")?;
    let answer: Value =
        serde_json::from_str(&text).map_err(|_| "skills.sh gave an answer Exo can't read.")?;
    let rows = blocking(move || directory_rows(&answer)).await?;
    Ok(json!({ "ok": true, "skills": rows }))
}

fn fingerprint(files: &Files) -> String {
    let lines: Vec<String> = files
        .iter()
        .map(|(name, item)| format!("{name}\n{}\n", sha256_hex(&item.content)))
        .collect();
    sha256_hex(lines.concat().as_bytes())
}

/// The files of a skill on this computer, to see whether they were changed here.
fn local_files(dir: &Path, below: &str, out: &mut Files, left: &mut u64) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = format!("{below}{}", entry.file_name().to_string_lossy());
        let meta = fs::symlink_metadata(entry.path())?;
        if crate::config::linked(&meta) || out.len() >= super::archive::MAX_SKILL_FILES {
            return Err(std::io::Error::other("Cannot compare this skill safely."));
        }
        if meta.is_dir() {
            local_files(&entry.path(), &format!("{name}/"), out, left)?;
        } else if meta.is_file() {
            let mut content = Vec::new();
            fs::File::open(entry.path())?
                .take(*left + 1)
                .read_to_end(&mut content)?;
            *left = left
                .checked_sub(content.len() as u64)
                .ok_or_else(|| std::io::Error::other("Skill too large."))?;
            out.insert(
                name,
                Item {
                    runs: false,
                    content,
                },
            );
        }
    }
    Ok(())
}

fn changed_here(name: &str, origin: &Origin) -> bool {
    let mut files = Files::new();
    let mut left = super::archive::MAX_SKILL_BYTES;
    let dir = shared_dir().join(name);
    if skills::check_storage(&dir).is_err() {
        return true;
    }
    let read = local_files(&dir, "", &mut files, &mut left);
    read.is_err() || fingerprint(&files) != origin.hash
}

fn write_files(dir: &Path, files: &Files) -> Result<(), String> {
    for (name, item) in files {
        if !name.split('/').all(skills::safe_component) {
            return Err("Invalid path in the downloaded skill.".into());
        }
        let path = dir.join(name);
        skills::check_storage(&path)?;
        let problem = |e: std::io::Error| format!("Exo couldn't save {}: {e}.", path.display());
        fs::create_dir_all(path.parent().expect("a folder")).map_err(problem)?;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .and_then(|mut f| f.write_all(&item.content))
            .map_err(problem)?;
        #[cfg(unix)]
        if item.runs {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).map_err(problem)?;
        }
    }
    Ok(())
}

/// Puts the files in place in one go. An older copy is kept with the removed skills.
fn put(name: &str, files: &Files, origin: Origin) -> Result<(), String> {
    let (copy, unfinished) = (
        shared_dir().join(name),
        shared_dir().join(format!(".new-{}", uuid::Uuid::new_v4())),
    );
    skills::check_storage(&copy)?;
    let mut kept = load()?;
    if copy.exists()
        && !kept
            .installed
            .get(name)
            .is_some_and(|old| old.source == origin.source && old.path == origin.path)
    {
        return Err(format!(
            "Another skill or folder called {name} is already here."
        ));
    }
    kept.installed.insert(name.to_string(), origin);
    fs::create_dir_all(shared_dir())
        .and_then(|()| fs::create_dir(&unfinished))
        .map_err(|e| format!("Exo couldn't prepare the shared folder: {e}."))?;
    let done = write_files(&unfinished, files).and_then(|()| {
        let old = copy.exists().then(|| set_aside(name)).transpose()?;
        let publish = fs::rename(&unfinished, &copy)
            .map_err(|e| format!("Exo couldn't create {}: {e}.", copy.display()))
            .and_then(|()| {
                save(&kept).map_err(|e| {
                    if fs::rename(&copy, &unfinished).is_err() {
                        return format!("{e} The new copy is still in the shared folder.");
                    }
                    e
                })
            });
        if let Err(problem) = publish {
            if let Some(old) = old {
                if fs::rename(old, &copy).is_err() {
                    return Err(format!("{problem} The old copy is in removed_skills."));
                }
            }
            return Err(problem);
        }
        Ok(())
    });
    if done.is_err() {
        // Only the half-made copy from just now.
        let _ = fs::remove_dir_all(&unfinished);
    }
    done
}

/// Finds the skill in the download: by its folder, or by name for skills.sh.
fn pick<'a>(
    all: &'a [Found],
    source: &Source,
    path: Option<&str>,
    name: &str,
) -> Result<&'a Found, String> {
    let found = match path {
        Some(path) => all.iter().find(|f| f.path == path),
        None => all
            .iter()
            .find(|f| f.name(source) == name)
            .or_else(|| all.iter().find(|f| f.title == name)),
    };
    found.ok_or_else(|| format!("{} doesn't have the skill {name} any more.", source.id()))
}

fn take(
    file: &Path,
    source: &Source,
    path: Option<&str>,
    name: &str,
) -> Result<(String, Files, Origin), String> {
    let all = skills_in(file, source)?;
    let found = pick(&all, source, path, name)?;
    let files = files_of(file, std::slice::from_ref(&found.path))?.remove(0);
    let origin = Origin {
        source: source.id(),
        path: found.path.clone(),
        hash: fingerprint(&files),
    };
    // skills.sh may use another name than the folder has. Then that is the one to look for later.
    let called = path.map_or_else(|| name.to_string(), |_| found.name(source));
    Ok((called, files, origin))
}

/// Installs a skill and switches it on for the chosen apps.
pub async fn install(
    id: &str,
    path: Option<String>,
    name: String,
    apps: Vec<String>,
) -> Result<String, String> {
    let source = Source::parse(id)?;
    apps.iter().try_for_each(|app| app_name(app).map(|_| ()))?;
    let file = fetch(&source, false).await?;
    blocking(move || {
        let (name, files, origin) = take(&file, &source, path.as_deref(), &name)?;
        check_name(&name)?;
        {
            let _guard = one_at_a_time();
            skills::check_storage(&shared_dir().join(&name))?;
            if is_skill(&shared_dir().join(&name)) {
                let ours = load()?.installed.get(&name).is_some_and(|o| o.source == origin.source && o.path == origin.path);
                if !ours {
                    return Err(format!("There is another shared skill called {name} already. Remove that one first."));
                }
            } else {
                put(&name, &files, origin)?;
            }
        }
        let wanted = APPS.iter().filter(|(app, _)| apps.iter().any(|a| a == app));
        let failed: Vec<String> = wanted.filter_map(|(app, _)| skills::set(std::slice::from_ref(&name), app, true).err()).collect();
        let note = if failed.is_empty() { String::new() } else { format!(". Not everywhere: {}", failed.join(" ")) };
        Ok(format!("Installed the skill {name}{note}"))
    })
    .await
}

/// Which installed skills have a newer version, and whether they were edited here.
pub async fn updates(again: bool) -> Result<Value, String> {
    let kept = blocking(load).await?;
    let mut by_source: BTreeMap<String, Vec<(String, Origin)>> = BTreeMap::new();
    for (name, origin) in kept.installed {
        check_name(&name)?;
        skills::check_storage(&shared_dir().join(&name))?;
        if is_skill(&shared_dir().join(&name)) {
            by_source
                .entry(origin.source.clone())
                .or_default()
                .push((name, origin));
        }
    }
    let looks = by_source.into_iter().map(|(id, installed)| async move {
        let file = fetch(&Source::parse(&id)?, again).await?;
        blocking(move || compare(&file, &installed)).await
    });
    let looked: Vec<Result<Vec<Value>, String>> = futures_util::stream::iter(looks)
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let (mut newer, mut problems) = (Vec::new(), Vec::new());
    for result in looked {
        match result {
            Ok(rows) => newer.extend(rows),
            Err(why) => problems.push(why),
        }
    }
    Ok(json!({ "ok": true, "newer": newer, "problems": problems }))
}

fn compare(file: &Path, installed: &[(String, Origin)]) -> Result<Vec<Value>, String> {
    let paths: Vec<String> = installed.iter().map(|(_, o)| o.path.clone()).collect();
    let now = files_of(file, &paths)?;
    let rows = installed
        .iter()
        .zip(now)
        .filter_map(|((name, origin), files)| {
            // Gone online: the copy here keeps working, and there is nothing to update to.
            let newer = files.contains_key("SKILL.md") && fingerprint(&files) != origin.hash;
            newer.then(|| json!({ "name": name, "edited": changed_here(name, origin) }))
        });
    Ok(rows.collect())
}

pub async fn update(name: String) -> Result<String, String> {
    check_name(&name)?;
    let gone = format!("Exo didn't install {name} from the internet.");
    let origin = blocking(load).await?.installed.remove(&name).ok_or(gone)?;
    let source = Source::parse(&origin.source)?;
    let file = fetch(&source, false).await?;
    blocking(move || {
        let (_, files, origin) = take(&file, &source, Some(&origin.path), &name)?;
        let _guard = one_at_a_time();
        put(&name, &files, origin)?;
        Ok(format!(
            "Updated the skill {name}. The old one is in removed_skills."
        ))
    })
    .await
}
