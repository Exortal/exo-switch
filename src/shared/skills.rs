//! Shared skills. Exo keeps one copy of each and puts a link to it in every app
//! where it is switched on, so an edit counts everywhere. Which apps have a skill
//! is read from their folders each time, so there is nothing that can get out of step.

use super::{app_dir, app_name, need_installed, Shown, APPS};
use crate::config::data_dir;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 500 * 1024 * 1024;
const DESCRIPTION_CHARS: usize = 300;

pub(super) fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn shared_dir() -> PathBuf {
    data_dir().join("skills")
}

pub fn dir_of(app: &str) -> PathBuf {
    app_dir(app).join("skills")
}

/// Shared files may be opened on Windows even when installed on Linux.
pub(super) fn safe_component(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "AUX" | "CON" | "CONIN$" | "CONOUT$" | "PRN" | "NUL"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            n.len() == 1 && n.as_bytes()[0].is_ascii_digit() || matches!(n, "¹" | "²" | "³")
        })
    });
    !device
        && !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '"', '*', '?', '<', '>', '|'])
        && !name.chars().any(char::is_control)
}

/// Check every app-owned parent, without following links or Windows junctions.
/// App-side links to shared skills are intentional and are handled separately.
pub(super) fn check_storage(path: &Path) -> Result<(), String> {
    let mut at = data_dir();
    let error = "Skills require a local, non-linked Exo folder.";
    let suffix = path.strip_prefix(&at).map_err(|_| error)?;
    let check = |path: &Path| match fs::symlink_metadata(path) {
        Ok(meta) if !crate::config::linked(&meta) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(error.to_string()),
    };
    check(&at)?;
    for part in suffix.components() {
        let Component::Normal(name) = part else {
            return Err(error.into());
        };
        at.push(name);
        check(&at)?;
    }
    Ok(())
}

/// A single folder name, so nothing outside the skill folders can be reached.
pub(super) fn check_name(name: &str) -> Result<(), String> {
    let mut parts = Path::new(name).components();
    let single = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    if !single || name.starts_with('.') || name.contains('%') || !safe_component(name) {
        return Err(format!("\"{name}\" isn't a skill's name."));
    }
    Ok(())
}

/// Where a link leads, without the `\\?\` that Windows may put in front.
fn target(link: &Path) -> Option<PathBuf> {
    let to = fs::read_link(link).ok()?;
    let text = to.to_string_lossy();
    let plain = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix(r"\??\"));
    Some(plain.map_or_else(|| to.clone(), PathBuf::from))
}

/// Exo's link, also when the copy it leads to is gone.
fn is_ours(path: &Path) -> bool {
    target(path).is_some_and(|to| to.parent() == Some(shared_dir().as_path()))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub(super) fn is_skill(dir: &Path) -> bool {
    dir.join("SKILL.md").is_file()
}

fn state(app: &str, name: &str) -> Shown {
    let path = dir_of(app).join(name);
    match () {
        () if is_ours(&path) && path.exists() => Shown::On,
        () if is_ours(&path) => Shown::Missing,
        () if exists(&path) => Shown::Own,
        () => Shown::Off,
    }
}

fn link(to: &Path, at: &Path) -> Result<(), String> {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, at);
    #[cfg(windows)]
    let made = windows_link(to, at);
    made.map_err(|e| format!("Exo couldn't create {}: {e}.", at.display()))
}

/// Ordinary links need extra rights on Windows; a junction works for everyone.
#[cfg(windows)]
fn windows_link(to: &Path, at: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const NO_RIGHTS: i32 = 1314;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match std::os::windows::fs::symlink_dir(to, at) {
        Err(e) if e.raw_os_error() == Some(NO_RIGHTS) => {}
        done => return done,
    }
    let (at, to) = (at.to_string_lossy(), to.to_string_lossy());
    if at.contains(['"', '%']) || to.contains(['"', '%']) {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "the folder's name has a % in it",
        ));
    }
    let out = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/D /V:OFF /C mklink /J \"{at}\" \"{to}\""))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    Err(std::io::Error::other(
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    ))
}

/// Removes only the link. A folder with files in it can't be removed by this.
fn unlink(at: &Path) -> Result<(), String> {
    let gone = if cfg!(windows) {
        fs::remove_dir(at)
    } else {
        fs::remove_file(at)
    };
    gone.map_err(|e| format!("Exo couldn't remove {}: {e}.", at.display()))
}

struct Copier {
    files: usize,
    bytes: u64,
}

impl Copier {
    fn copy(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        let problem = |e: std::io::Error| format!("Exo couldn't copy {}: {e}.", from.display());
        fs::create_dir_all(to).map_err(problem)?;
        for entry in fs::read_dir(from).map_err(problem)? {
            let entry = entry.map_err(problem)?;
            let (path, to) = (entry.path(), to.join(entry.file_name()));
            let about = fs::symlink_metadata(&path).map_err(problem)?;
            if crate::config::linked(&about) {
                return Err(format!("Exo won't copy a link inside {}.", from.display()));
            }
            if about.is_dir() {
                self.copy(&path, &to)?;
                continue;
            }
            if !about.is_file() {
                continue;
            }
            self.files += 1;
            self.bytes += about.len();
            if self.files > MAX_FILES || self.bytes > MAX_BYTES {
                return Err(format!("{} is too big to share.", from.display()));
            }
            fs::copy(&path, &to).map_err(problem)?;
        }
        Ok(())
    }
}

/// Makes Exo's copy from the first app that has the skill.
fn adopt(name: &str) -> Result<(), String> {
    let copy = shared_dir().join(name);
    if is_skill(&copy) {
        return Ok(());
    }
    let own = APPS
        .iter()
        .map(|(app, _)| dir_of(app).join(name))
        .find(|dir| is_skill(dir));
    let from = own.ok_or_else(|| format!("No app has a skill called {name}."))?;
    copy_in(name, &from)
}

/// Makes Exo's copy of a skill in any folder.
pub(super) fn copy_in(name: &str, from: &Path) -> Result<(), String> {
    check_name(name)?;
    let copy = shared_dir().join(name);
    check_storage(&copy)?;
    let unfinished = shared_dir().join(format!(".new-{}", uuid::Uuid::new_v4()));
    let done = Copier { files: 0, bytes: 0 }
        .copy(from, &unfinished)
        .and_then(|()| {
            fs::rename(&unfinished, &copy)
                .map_err(|e| format!("Exo couldn't create {}: {e}.", copy.display()))
        });
    if done.is_err() {
        // Only the half-made copy from just now.
        let _ = fs::remove_dir_all(&unfinished);
    }
    done
}

fn toggle(name: &str, app: &str, on: bool) -> Result<(), String> {
    let app_name = if on {
        need_installed(app)?
    } else {
        app_name(app)?
    };
    let at = dir_of(app).join(name);
    match (state(app, name), on) {
        (Shown::On, true) | (Shown::Off, false) => return Ok(()),
        (Shown::Own, _) => {
            return Err(format!(
                "{app_name} has its own copy of {name}, which Exo leaves alone."
            ));
        }
        (Shown::On | Shown::Missing, false) => return unlink(&at),
        _ => {}
    }
    adopt(name)?;
    if exists(&at) {
        unlink(&at)?;
    }
    let dir = dir_of(app);
    fs::create_dir_all(&dir).map_err(|e| format!("Exo couldn't create {}: {e}.", dir.display()))?;
    link(&shared_dir().join(name), &at)
}

/// Links whose shared copy is gone.
pub(super) fn missing(app: &str) -> Result<Vec<String>, String> {
    let names = names_in(&dir_of(app))?;
    Ok(names
        .into_iter()
        .filter(|name| state(app, name) == Shown::Missing)
        .collect())
}

/// How it went for each of them.
pub(super) fn set_each(
    names: &[String],
    app: &str,
    on: bool,
) -> Result<Vec<Result<(), String>>, String> {
    names.iter().try_for_each(|name| check_name(name))?;
    let _guard = one_at_a_time();
    Ok(names.iter().map(|name| toggle(name, app, on)).collect())
}

/// Switches skills on or off for one app. With several, one that doesn't work
/// doesn't stop the others.
pub fn set(names: &[String], app: &str, on: bool) -> Result<String, String> {
    let app_name = app_name(app)?;
    let results = set_each(names, app, on)?;
    let problems: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
    let word = if on { "on" } else { "off" };
    match (names, problems.as_slice()) {
        ([], _) => Err("No skill was chosen.".to_string()),
        ([name], []) => Ok(format!("Switched the skill {name} {word} for {app_name}")),
        ([_], [problem, ..]) => Err(problem.to_string()),
        (all, []) => Ok(format!(
            "Switched {} skills {word} for {app_name}",
            all.len()
        )),
        (all, some) => {
            let done = all.len() - some.len();
            Ok(format!(
                "Switched {done} of {} skills {word} for {app_name}. {} left alone: {}",
                all.len(),
                some.len(),
                some[0]
            ))
        }
    }
}

/// Takes a skill out of every app Exo put it in. The copy is only moved away.
pub fn delete(name: &str) -> Result<String, String> {
    check_name(name)?;
    let _guard = one_at_a_time();
    let copy = shared_dir().join(name);
    if !exists(&copy) {
        return Err(format!("There is no shared skill called {name}."));
    }
    for (app, _) in APPS {
        if matches!(state(app, name), Shown::On | Shown::Missing) {
            unlink(&dir_of(app).join(name))?;
        }
    }
    let to = set_aside(name)?;
    super::finder::forget(name)?;
    Ok(format!(
        "Removed the skill {name}. Its files are in {}",
        to.display()
    ))
}

/// Moves Exo's copy to where removed skills are kept.
pub(super) fn set_aside(name: &str) -> Result<PathBuf, String> {
    let copy = shared_dir().join(name);
    let removed = data_dir().join("removed_skills");
    check_storage(&copy)?;
    check_storage(&removed)?;
    let to = removed.join(format!(
        "{name}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S%3f")
    ));
    let moved = fs::create_dir_all(&removed).and_then(|()| fs::rename(&copy, &to));
    moved.map_err(|e| format!("Exo couldn't move {}: {e}.", copy.display()))?;
    Ok(to)
}

pub(super) fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Exo couldn't read {}: {e}.", dir.display())),
    };
    let names = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok());
    Ok(names.filter(|n| check_name(n).is_ok()).collect())
}

/// How long a skill's text is, for skills in the usual folders.
pub fn text_of(name: &str) -> Option<String> {
    check_name(name).ok()?;
    let folders = std::iter::once(shared_dir()).chain(APPS.iter().map(|(app, _)| dir_of(app)));
    folders
        .into_iter()
        .find_map(|dir| fs::read_to_string(dir.join(name).join("SKILL.md")).ok())
}

/// The description at the top of a SKILL.md, on one line.
pub fn description(text: &str) -> String {
    field(text, "description")
}

/// One of the values at the top of a SKILL.md, on one line.
pub fn field(text: &str, key: &str) -> String {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let head = text
        .strip_prefix("---\n")
        .and_then(|t| t.split_once("\n---").map(|(head, _)| head));
    let mut lines = head.unwrap_or_default().lines();
    let Some(first) = lines.find_map(|l| l.strip_prefix(key)?.strip_prefix(':')) else {
        return String::new();
    };
    let first = first.trim();
    let folded = matches!(first, "" | ">" | "|" | ">-" | "|-" | ">+" | "|+");
    let rest = lines.take_while(|l| l.starts_with([' ', '\t']) || l.is_empty());
    let mut words: Vec<&str> = if folded { Vec::new() } else { vec![first] };
    words.extend(rest.map(str::trim));
    let line = words.join(" ");
    let line = line.trim();
    let quoted = ['"', '\'']
        .iter()
        .find_map(|q| line.strip_prefix(*q)?.strip_suffix(*q));
    quoted
        .unwrap_or(line)
        .chars()
        .take(DESCRIPTION_CHARS)
        .collect()
}

pub(super) fn describe(dir: &Path) -> String {
    let mut head = Vec::new();
    let read =
        fs::File::open(dir.join("SKILL.md")).and_then(|f| f.take(8192).read_to_end(&mut head));
    // A character cut in half at the end doesn't matter here.
    read.map(|_| description(&String::from_utf8_lossy(&head)))
        .unwrap_or_default()
}

pub fn list() -> Result<Value, String> {
    let _guard = one_at_a_time();
    let mut skills: BTreeMap<String, (PathBuf, bool, BTreeMap<&str, Shown>)> = BTreeMap::new();
    for name in names_in(&shared_dir())? {
        let dir = shared_dir().join(&name);
        skills.insert(name, (dir, true, BTreeMap::new()));
    }
    for (app, _) in APPS {
        for name in names_in(&dir_of(app))? {
            let dir = dir_of(app).join(&name);
            let shown = state(app, &name);
            if skills.contains_key(&name) || shown == Shown::Missing || is_skill(&dir) {
                let entry = skills.entry(name).or_insert((dir, false, BTreeMap::new()));
                entry.2.insert(app, shown);
            }
        }
    }
    let origins = super::finder::origins()?;
    let rows = skills.into_iter().map(|(name, (dir, shared, states))| {
        json!({ "name": name, "about": describe(&dir), "shared": shared, "states": states,
            "from": origins.get(&name).filter(|_| shared) })
    });
    Ok(json!({ "ok": true, "skills": rows.collect::<Vec<_>>() }))
}
