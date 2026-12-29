//! Fetches a GitHub repository as one file and reads the skills in it. Nothing is
//! unpacked to disk here: files are only handed out by name and content.

use super::skills::{check_storage, field, safe_component};
use crate::config::data_dir;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use reqwest::redirect::Policy;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const FRESH_FOR: Duration = Duration::from_secs(6 * 3600);
const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;
const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;
pub(super) const MAX_SKILL_BYTES: u64 = 100 * 1024 * 1024;
pub(super) const MAX_SKILL_FILES: usize = 5000;
const MAX_HEAD: u64 = 256 * 1024;

/// A repository on GitHub, written `owner/name` or `owner/name@branch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub repo: String,
    pub branch: Option<String>,
}

fn plain(text: &str, extra: &[char]) -> bool {
    let ok =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') || extra.contains(&c);
    !text.is_empty()
        && text.len() <= 200
        && !text.starts_with(['-', '.', '/'])
        && !text.contains("..")
        && text.chars().all(ok)
}

impl Source {
    /// Takes the short form and any link to a repository on GitHub.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim().trim_end_matches('/');
        let wrong = || format!("\"{text}\" isn't a GitHub repository. Write it as owner/name.");
        let link = ["https://github.com/", "http://github.com/", "github.com/"]
            .iter()
            .find_map(|p| text.strip_prefix(p));
        let (repo, branch) = match link {
            Some(rest) => rest
                .split_once("/tree/")
                .map_or((rest, None), |(repo, branch)| (repo, Some(branch))),
            None => text
                .split_once('@')
                .map_or((text, None), |(repo, branch)| (repo, Some(branch))),
        };
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let (owner, name) = repo.split_once('/').ok_or_else(wrong)?;
        if !plain(owner, &[])
            || !plain(name, &[])
            || !branch.is_none_or(|b| {
                plain(b, &['/']) && b.split('/').all(|part| !matches!(part, "" | "." | ".."))
            })
        {
            return Err(wrong());
        }
        Ok(Self {
            repo: repo.to_string(),
            branch: branch.map(str::to_string),
        })
    }

    pub fn id(&self) -> String {
        self.branch
            .as_ref()
            .map_or_else(|| self.repo.clone(), |b| format!("{}@{b}", self.repo))
    }

    fn address(&self) -> String {
        format!(
            "https://github.com/{}/archive/{}.tar.gz",
            self.repo,
            self.branch.as_deref().unwrap_or("HEAD")
        )
    }

    /// Only the two review sites are supported. Remote filenames are URL
    /// segments, not URL syntax, query strings or navigation instructions.
    fn review_url(&self, site: &str, parts: &[&str]) -> Option<String> {
        let mut url = reqwest::Url::parse(match site {
            "github" => "https://github.com",
            "directory" => "https://skills.sh",
            _ => return None,
        })
        .ok()?;
        {
            let mut segments = url.path_segments_mut().ok()?;
            for part in std::iter::once(self.repo.as_str()).chain(parts.iter().copied()) {
                for segment in part.split('/') {
                    if !safe_component(segment) {
                        return None;
                    }
                    segments.push(segment);
                }
            }
        }
        Some(url.to_string())
    }

    pub fn page(&self, path: &str) -> Option<String> {
        let mut parts = vec!["tree", self.branch.as_deref().unwrap_or("HEAD")];
        if !path.is_empty() {
            parts.push(path);
        }
        self.review_url("github", &parts)
    }

    pub fn directory_page(&self, skill: &str) -> Option<String> {
        self.review_url("directory", &[skill])
    }

    pub fn cached(&self) -> PathBuf {
        // Flattening slashes with "--" confused distinct owners and branches.
        let name = crate::updater::sha256_hex(self.id().as_bytes());
        data_dir()
            .join("skill_downloads")
            .join(format!("{name}.tar.gz"))
    }
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let only_github = Policy::custom(|to| {
            let known = matches!(
                to.url().host_str(),
                Some("github.com" | "codeload.github.com")
            );
            if known
                && to.url().scheme() == "https"
                && to.url().username().is_empty()
                && to.url().password().is_none()
                && to.url().port().is_none()
                && to.previous().len() < 6
            {
                to.follow()
            } else {
                to.error("GitHub sent Exo somewhere else")
            }
        });
        reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300))
            .user_agent("exo-switch")
            .redirect(only_github)
            .build()
            .expect("build the download client")
    })
}

fn is_fresh(file: &Path) -> bool {
    let age = fs::metadata(file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    age.is_some_and(|age| age < FRESH_FOR)
}

/// The repository as one file. A copy from the last few hours is used again.
pub async fn fetch(source: &Source, again: bool) -> Result<PathBuf, String> {
    let file = source.cached();
    check_storage(&file)?;
    if !again && is_fresh(&file) {
        return Ok(file);
    }
    let dir = file.parent().expect("a folder").to_path_buf();
    fs::create_dir_all(&dir).map_err(|e| format!("Exo couldn't create {}: {e}.", dir.display()))?;
    let part = dir.join(format!(".part-{}", uuid::Uuid::new_v4()));
    let done = match download(source, &part).await {
        Ok(()) => fs::rename(&part, &file)
            .map_err(|e| format!("Exo couldn't save {}: {e}.", file.display())),
        Err(why) => Err(why),
    };
    if done.is_err() {
        // Only the unfinished download from just now.
        let _ = fs::remove_file(&part);
    }
    done.map(|()| file)
}

async fn download(source: &Source, to: &Path) -> Result<(), String> {
    let id = source.id();
    let answer = client().get(source.address()).send().await;
    let answer =
        answer.map_err(|e| format!("Exo couldn't reach GitHub for {id}: {}.", e.without_url()))?;
    match answer.status().as_u16() {
        200 => {}
        404 => return Err(format!("GitHub has no public repository {id}.")),
        429 | 403 => {
            return Err(format!(
                "GitHub is limiting downloads right now. Try {id} again later."
            ))
        }
        code => return Err(format!("GitHub answered {code} for {id}.")),
    }
    let disk = |e: std::io::Error| format!("Exo couldn't save {}: {e}.", to.display());
    let mut file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(to)
        .await
        .map_err(disk)?;
    let (mut body, mut size) = (answer.bytes_stream(), 0u64);
    while let Some(piece) = body.next().await {
        let piece =
            piece.map_err(|e| format!("The download of {id} stopped: {}.", e.without_url()))?;
        size += piece.len() as u64;
        if size > MAX_DOWNLOAD {
            return Err(format!("{id} is too big to download."));
        }
        file.write_all(&piece).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The folder in the repository. Empty when the whole repository is one skill.
    pub path: String,
    /// What the skill calls itself.
    pub title: String,
    pub about: String,
}

impl Found {
    /// The folder name it gets on this computer.
    pub fn name(&self, source: &Source) -> String {
        let all = if self.path.is_empty() {
            &source.repo
        } else {
            &self.path
        };
        all.rsplit('/').next().unwrap_or_default().to_string()
    }
}

/// `path` without the folder GitHub puts around everything. `None` for anything
/// that could end up outside the skill's folder.
fn inside(path: &Path) -> Option<String> {
    let mut names = Vec::new();
    for part in path.components() {
        let Component::Normal(name) = part else {
            return None;
        };
        let name = name.to_str()?;
        if !safe_component(name) {
            return None;
        }
        names.push(name);
    }
    (names.len() > 1).then(|| names[1..].join("/"))
}

/// Calls `each` with every ordinary file. Links are left out: they could lead anywhere.
fn walk(
    file: &Path,
    mut each: impl FnMut(&str, bool, &mut dyn Read) -> Result<(), String>,
) -> Result<(), String> {
    let broken = |e: std::io::Error| format!("The download {} can't be read: {e}.", file.display());
    check_storage(file)?;
    let meta = fs::symlink_metadata(file).map_err(broken)?;
    if !meta.is_file() || meta.len() > MAX_DOWNLOAD {
        return Err("Invalid skill download.".into());
    }
    let raw = fs::File::open(file).map_err(broken)?;
    let mut archive =
        tar::Archive::new(GzDecoder::new(std::io::BufReader::new(raw)).take(MAX_UNPACKED));
    for entry in archive.entries().map_err(broken)? {
        let mut entry = entry.map_err(broken)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry.path().ok().and_then(|p| inside(&p));
        let runs = entry.header().mode().is_ok_and(|m| m & 0o111 != 0);
        if let Some(name) = name {
            each(&name, runs, &mut entry)?;
        }
    }
    Ok(())
}

/// Every skill in the repository. A copy of the same skill for another app, or a
/// skill inside a skill, is left out.
pub fn skills_in(file: &Path, source: &Source) -> Result<Vec<Found>, String> {
    let mut all = Vec::new();
    walk(file, |name, _, content| {
        let path = match name.rsplit_once('/') {
            Some((path, "SKILL.md")) => path,
            None if name == "SKILL.md" => "",
            _ => return Ok(()),
        };
        if all.len() >= MAX_SKILL_FILES {
            return Err("This repository contains too many skills.".into());
        }
        let mut head = Vec::new();
        content
            .take(MAX_HEAD)
            .read_to_end(&mut head)
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&head);
        all.push(Found {
            path: path.to_string(),
            title: field(&text, "name"),
            about: field(&text, "description"),
        });
        Ok(())
    })?;
    all.sort_by_key(|f| (f.path.split('/').count(), f.path.clone()));
    let mut kept: BTreeMap<String, Found> = BTreeMap::new();
    let mut paths: Vec<String> = Vec::new();
    for found in all {
        let nested = paths
            .iter()
            .any(|p| !p.is_empty() && found.path.starts_with(&format!("{p}/")));
        let name = found.name(source).to_ascii_lowercase();
        if !nested && !kept.contains_key(&name) {
            paths.push(found.path.clone());
            kept.insert(name, found);
        }
    }
    Ok(kept.into_values().collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub runs: bool,
    pub content: Vec<u8>,
}

/// The files of one skill, by their name inside its folder.
pub type Files = BTreeMap<String, Item>;

pub fn files_of(file: &Path, paths: &[String]) -> Result<Vec<Files>, String> {
    let mut all = vec![Files::new(); paths.len()];
    let mut sizes = vec![0u64; paths.len()];
    walk(file, |name, runs, content| {
        let place = paths.iter().enumerate().find_map(|(i, path)| {
            if path.is_empty() {
                Some((i, name))
            } else {
                Some((i, name.strip_prefix(path.as_str())?.strip_prefix('/')?))
            }
        });
        let Some((i, rest)) = place else {
            return Ok(());
        };
        let left = MAX_SKILL_BYTES - sizes[i];
        let mut bytes = Vec::new();
        content
            .take(left + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > left || all[i].len() >= MAX_SKILL_FILES {
            return Err(format!("The skill in {} is too big.", paths[i]));
        }
        sizes[i] += bytes.len() as u64;
        if all[i]
            .insert(
                rest.to_string(),
                Item {
                    runs,
                    content: bytes,
                },
            )
            .is_some()
        {
            return Err("The skill archive contains duplicate paths.".into());
        }
        Ok(())
    })?;
    Ok(all)
}
