//! A small database with every chat's title and what was said in it, so the list
//! and the search are quick. It is only a copy: deleting it loses nothing.

use super::{readers, skill_use, sources, Chat, Kind, Source};
use crate::config::{data_dir, home_dir};
use crate::usage_sync::files::env_or;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::sync_channel;
use std::sync::Mutex;
use std::time::Duration;

/// Raise this when a reader changes, so old copies are made again.
const VERSION: i64 = 3;
/// A line's number in the search table is `chat << LINE_BITS | message`.
const LINE_BITS: i64 = 24;
const PAGE: i64 = 40;
const SNIPPETS: i64 = 3;
const FOLDERS: i64 = 200;
/// The search needs this many letters in a row.
const MIN_LETTERS: usize = 3;
/// Marks around a match, for the page to turn into highlights.
pub const MARK: (char, char) = ('\u{1}', '\u{2}');

const TABLES: &str = "
    CREATE TABLE files (path TEXT PRIMARY KEY, app TEXT NOT NULL, time INTEGER, size INTEGER);
    CREATE TABLE chats (
        key INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL, app TEXT NOT NULL,
        id TEXT NOT NULL, title TEXT, folder TEXT, started INTEGER, active INTEGER,
        messages INTEGER, UNIQUE (path, id));
    CREATE INDEX chats_active ON chats (active);
    CREATE VIRTUAL TABLE lines USING fts5 (text, kind UNINDEXED, at UNINDEXED, tokenize = 'trigram');
    CREATE TABLE skill_uses (chat INTEGER, name TEXT, at INTEGER, tokens INTEGER);
    CREATE INDEX skill_uses_chat ON skill_uses (chat);
    CREATE TABLE skill_lists (chat INTEGER PRIMARY KEY, skills INTEGER, tokens INTEGER);";

fn path() -> PathBuf {
    data_dir().join("chats.db")
}

fn connect() -> rusqlite::Result<Connection> {
    let db = Connection::open(path())?;
    db.busy_timeout(Duration::from_secs(10))?;
    let _: String = db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    Ok(db)
}

fn is_current(db: &Connection) -> bool {
    db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .is_ok_and(|v| v == VERSION)
        && db.prepare("SELECT key FROM chats LIMIT 1").is_ok()
}

pub fn open() -> Result<Connection, String> {
    let problem = |e: &dyn std::fmt::Display| format!("Exo couldn't open its list of chats: {e}.");
    static MAKING: Mutex<()> = Mutex::new(());
    let _guard = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(db) = connect().ok().filter(is_current) {
        return Ok(db);
    }
    // New, from an older Exo, or damaged. It can always be made again.
    for end in ["", "-wal", "-shm"] {
        let file = path().with_file_name(format!("chats.db{end}"));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(problem(&e)),
            _ => {}
        }
    }
    std::fs::create_dir_all(data_dir()).map_err(|e| problem(&e))?;
    let db = connect().map_err(|e| problem(&e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let only_me = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path(), only_me).map_err(|e| problem(&e))?;
    }
    db.execute_batch(&format!(
        "BEGIN;{TABLES} PRAGMA user_version = {VERSION}; COMMIT;"
    ))
    .map_err(|e| problem(&e))?;
    Ok(db)
}

/// Reads every chat file that is new or has changed. `progress` gets the number
/// of files done and the number to do.
pub fn refresh(progress: impl Fn(usize, usize)) -> Result<(), String> {
    let mut db = open()?;
    let problem = |e: rusqlite::Error| format!("Exo couldn't update its list of chats: {e}.");
    let known = known_files(&db).map_err(problem)?;
    let found = sources();
    forget_deleted(&mut db, &known, &found).map_err(problem)?;
    let changed: Vec<(Source, (i64, i64))> = found
        .into_iter()
        .filter_map(|s| s.stamp().map(|stamp| (s, stamp)))
        .filter(|(s, stamp)| known.get(&s.path.to_string_lossy().into_owned()) != Some(stamp))
        .collect();
    let total = changed.len();
    progress(0, total);

    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4));
    // A short queue, so big chats don't pile up in memory.
    let (send, receive) = sync_channel(workers);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let (send, next, changed) = (send.clone(), &next, &changed);
            scope.spawn(move || {
                while let Some((source, stamp)) =
                    changed.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    // A chat that makes its reader panic must not stop the others.
                    let chats =
                        std::panic::catch_unwind(|| (source.read)(&source.path)).unwrap_or(None);
                    if send.send((source, *stamp, chats)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(send);
        for (done, (source, stamp, chats)) in receive.into_iter().enumerate() {
            // A file that can't be read now keeps its old entry and is tried again later.
            if let Some(chats) = chats {
                store(&mut db, source, stamp, &chats).map_err(problem)?;
            }
            progress(done + 1, total);
        }
        Ok::<(), String>(())
    })?;
    name_codex_chats(&db).map_err(problem)
}

fn known_files(db: &Connection) -> rusqlite::Result<HashMap<String, (i64, i64)>> {
    let mut query = db.prepare("SELECT path, time, size FROM files")?;
    let rows = query.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
    rows.collect()
}

fn forget_deleted(
    db: &mut Connection,
    known: &HashMap<String, (i64, i64)>,
    found: &[Source],
) -> rusqlite::Result<()> {
    let found: std::collections::HashSet<_> = found
        .iter()
        .map(|s| s.path.to_string_lossy().into_owned())
        .collect();
    let gone = |path: &&String| {
        !found.contains(*path) && matches!(PathBuf::from(path).try_exists(), Ok(false))
    };
    let tx = db.transaction()?;
    for path in known.keys().filter(gone) {
        let mut query = tx.prepare("SELECT key FROM chats WHERE path = ?1")?;
        let keys = query
            .query_map([path], |r| r.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        for key in keys {
            drop_lines(&tx, key)?;
        }
        tx.execute("DELETE FROM chats WHERE path = ?1", [path])?;
        tx.execute("DELETE FROM files WHERE path = ?1", [path])?;
    }
    tx.commit()
}

fn drop_lines(db: &Connection, key: i64) -> rusqlite::Result<()> {
    let first = key << LINE_BITS;
    let last = ((key + 1) << LINE_BITS) - 1;
    db.execute("DELETE FROM skill_uses WHERE chat = ?1", [key])?;
    db.execute("DELETE FROM skill_lists WHERE chat = ?1", [key])?;
    db.execute(
        "DELETE FROM lines WHERE rowid BETWEEN ?1 AND ?2",
        [first, last],
    )
    .map(|_| ())
}

fn store_skills(db: &Connection, key: i64, chat: &Chat) -> rusqlite::Result<()> {
    for used in skill_use::find(&chat.messages)
        .into_iter()
        .map(skill_use::without_other_output)
    {
        let at = if used.at > 0 { used.at } else { chat.active };
        db.execute(
            "INSERT INTO skill_uses (chat, name, at, tokens) VALUES (?1, ?2, ?3, ?4)",
            params![key, used.name, at, used.tokens],
        )?;
    }
    if let Some(list) = chat
        .skill_list
        .clone()
        .or_else(|| skill_use::listed(&chat.messages))
    {
        db.execute(
            "INSERT INTO skill_lists (chat, skills, tokens) VALUES (?1, ?2, ?3)",
            params![key, list.skills, list.tokens],
        )?;
    }
    Ok(())
}

fn store(
    db: &mut Connection,
    source: &Source,
    stamp: (i64, i64),
    chats: &[Chat],
) -> rusqlite::Result<()> {
    let path = source.path.to_string_lossy();
    let tx = db.transaction()?;
    let mut old: HashMap<String, (i64, i64, i64)> = {
        let mut query =
            tx.prepare("SELECT id, key, active, messages FROM chats WHERE path = ?1")?;
        let rows = query.query_map([&path], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    for chat in chats {
        let count = chat.messages.len() as i64;
        let before = old.remove(&chat.id);
        // A database app has every chat in one file, so most didn't change.
        let same =
            chats.len() > 1 && before.is_some_and(|(_, a, n)| (a, n) == (chat.active, count));
        let key: i64 = tx.query_row(
            "INSERT INTO chats (path, app, id, title, folder, started, active, messages)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (path, id) DO UPDATE SET title = excluded.title, folder = excluded.folder,
                started = excluded.started, active = excluded.active, messages = excluded.messages
             RETURNING key",
            params![
                path,
                source.app,
                chat.id,
                chat.title,
                chat.folder,
                chat.started,
                chat.active,
                count
            ],
            |r| r.get(0),
        )?;
        if same {
            continue;
        }
        drop_lines(&tx, key)?;
        store_skills(&tx, key, chat)?;
        let mut add =
            tx.prepare_cached("INSERT INTO lines (rowid, text, kind, at) VALUES (?1, ?2, ?3, ?4)")?;
        for (i, message) in chat.messages.iter().enumerate().take(1 << LINE_BITS) {
            let kind = match message.kind {
                Kind::User => "user",
                Kind::Assistant => "assistant",
                _ => continue,
            };
            add.execute(params![
                (key << LINE_BITS) | i as i64,
                message.text,
                kind,
                message.at
            ])?;
        }
    }
    for (key, ..) in old.into_values() {
        drop_lines(&tx, key)?;
        tx.execute("DELETE FROM chats WHERE key = ?1", [key])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO files (path, app, time, size) VALUES (?1, ?2, ?3, ?4)",
        params![path, source.app, stamp.0, stamp.1],
    )?;
    tx.commit()
}

/// Codex keeps the names of its chats in one separate file.
fn name_codex_chats(db: &Connection) -> rusqlite::Result<()> {
    let home = env_or("CODEX_HOME", home_dir().join(".codex"));
    let mut rename = db.prepare(
        "UPDATE chats SET title = ?2 WHERE app = 'codex' AND id = ?1 AND title IS NOT ?2",
    )?;
    for (id, title) in readers::codex_titles(&home) {
        rename.execute([id, title])?;
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Query {
    pub text: String,
    pub app: String,
    pub folder: String,
    /// Keep the chats of one folder together, the folder used last first.
    pub by_folder: bool,
    pub page: i64,
}

#[derive(Debug, Serialize)]
pub struct Snippet {
    /// The message's place in the chat.
    pub message: i64,
    pub kind: String,
    pub at: i64,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Row {
    pub key: i64,
    pub app: String,
    pub app_name: String,
    pub id: String,
    pub title: Option<String>,
    pub folder: Option<String>,
    pub started: i64,
    pub active: i64,
    pub messages: i64,
    /// How many messages match the search.
    pub hits: i64,
    pub snippets: Vec<Snippet>,
    /// What to type to continue it, for apps that can.
    pub command: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub chats: Vec<Row>,
    pub total: i64,
    pub page: i64,
    pub pages: i64,
    pub apps: Vec<(String, i64)>,
    pub folders: Vec<(String, i64)>,
}

fn like(word: &str) -> String {
    let safe = word
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{safe}%")
}

/// What to look for in the messages: every word, in one message.
struct Search {
    /// `None` when all words are too short to look up.
    long: Option<String>,
    short: Vec<String>,
}

impl Search {
    fn new(words: &[&str]) -> Self {
        let is_long = |w: &&&str| w.chars().count() >= MIN_LETTERS;
        let quoted = |w: &&str| format!("\"{}\"", w.replace('"', "\"\""));
        let long: Vec<String> = words.iter().filter(is_long).map(quoted).collect();
        let short = words
            .iter()
            .filter(|w| !is_long(w))
            .map(|w| like(w))
            .collect();
        Self {
            long: (!long.is_empty()).then(|| long.join(" AND ")),
            short,
        }
    }

    /// The condition, and the values it needs in order.
    fn sql(&self) -> Option<(String, Vec<String>)> {
        let mut sql = "lines MATCH ?".to_string();
        let mut values = vec![self.long.clone()?];
        for word in &self.short {
            sql.push_str(" AND text LIKE ? ESCAPE '\\'");
            values.push(word.clone());
        }
        Some((sql, values))
    }
}

pub fn search(query: &Query) -> Result<Page, String> {
    let db = open()?;
    find(&db, query).map_err(|e| format!("Exo couldn't search your chats: {e}."))
}

fn find(db: &Connection, query: &Query) -> rusqlite::Result<Page> {
    let words: Vec<&str> = query.text.split_whitespace().collect();
    let lines = Search::new(&words).sql();
    let mut values: Vec<Box<dyn ToSql>> = Vec::new();
    let mut with = "WITH hit (chat, hits) AS (SELECT 0, 0 WHERE 0)".to_string();
    if let Some((sql, found)) = &lines {
        with = format!(
            "WITH hit (chat, hits) AS
             (SELECT rowid >> {LINE_BITS}, count(*) FROM lines WHERE {sql} GROUP BY 1)"
        );
        values.extend(found.iter().map(|v| Box::new(v.clone()) as Box<dyn ToSql>));
    }
    let mut wanted = vec!["1".to_string()];
    if !words.is_empty() {
        let title = vec![
            "(coalesce(title, '') || ' ' || coalesce(folder, '')) LIKE ? ESCAPE '\\'";
            words.len()
        ];
        wanted.push(format!("(hits > 0 OR ({}))", title.join(" AND ")));
        values.extend(words.iter().map(|w| Box::new(like(w)) as Box<dyn ToSql>));
    }
    for (column, value) in [("app", &query.app), ("folder", &query.folder)] {
        if !value.is_empty() {
            wanted.push(format!("{column} = ?"));
            values.push(Box::new(value.clone()));
        }
    }
    let from = format!(
        "FROM chats LEFT JOIN hit ON hit.chat = chats.key WHERE {}",
        wanted.join(" AND ")
    );
    let total: i64 = db.query_row(
        &format!("{with} SELECT count(*) {from}"),
        params_from_iter(values.iter()),
        |r| r.get(0),
    )?;
    let pages = ((total + PAGE - 1) / PAGE).max(1);
    let page = query.page.clamp(1, pages);
    let order = if query.by_folder {
        "max(active) OVER (PARTITION BY folder) DESC, folder, "
    } else {
        ""
    };
    let sql = format!(
        "{with} SELECT key, app, id, title, folder, started, active, messages, coalesce(hits, 0)
         {from} ORDER BY {order}active DESC, key DESC LIMIT {PAGE} OFFSET {}",
        (page - 1) * PAGE
    );
    let mut rows: Vec<Row> = db
        .prepare(&sql)?
        .query_map(params_from_iter(values.iter()), row)?
        .collect::<Result<_, _>>()?;
    if let Some((sql, values)) = &lines {
        for row in rows.iter_mut().filter(|r| r.hits > 0) {
            row.snippets = snippets(db, row.key, sql, values)?;
        }
    }
    let count = |column: &str, limit: i64| -> rusqlite::Result<Vec<(String, i64)>> {
        let sql = format!(
            "SELECT {column}, count(*) FROM chats WHERE {column} IS NOT NULL
             GROUP BY 1 ORDER BY max(active) DESC LIMIT {limit}"
        );
        let mut query = db.prepare(&sql)?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    };
    let (apps, folders) = (count("app", FOLDERS)?, count("folder", FOLDERS)?);
    Ok(Page {
        chats: rows,
        total,
        page,
        pages,
        apps,
        folders,
    })
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let (app, id): (String, String) = (r.get(1)?, r.get(2)?);
    Ok(Row {
        key: r.get(0)?,
        app_name: super::app_name(&app).to_string(),
        command: super::resume::command(&app, &id).map(|words| words.join(" ")),
        app,
        id,
        title: r.get(3)?,
        folder: r.get(4)?,
        started: r.get(5)?,
        active: r.get(6)?,
        messages: r.get(7)?,
        hits: r.get(8)?,
        snippets: Vec::new(),
    })
}

fn snippets(
    db: &Connection,
    key: i64,
    wanted: &str,
    values: &[String],
) -> rusqlite::Result<Vec<Snippet>> {
    let first = key << LINE_BITS;
    let sql = format!(
        "SELECT rowid - {first}, kind, at, snippet(lines, 0, '{}', '{}', '…', 40) FROM lines
         WHERE {wanted} AND rowid BETWEEN {first} AND {} ORDER BY rowid DESC LIMIT {SNIPPETS}",
        MARK.0,
        MARK.1,
        first + (1 << LINE_BITS) - 1
    );
    let mut query = db.prepare(&sql)?;
    let rows = query.query_map(params_from_iter(values), |r| {
        Ok(Snippet {
            message: r.get(0)?,
            kind: r.get(1)?,
            at: r.get(2)?,
            text: r.get(3)?,
        })
    })?;
    rows.collect()
}

/// One chat's entry and the file it is in. The page only ever names a chat by
/// this key, so it can't ask for any other file.
pub fn get(key: i64) -> Result<(Row, PathBuf), String> {
    let db = open()?;
    let sql = "SELECT key, app, id, title, folder, started, active, messages, 0, path
        FROM chats WHERE key = ?1";
    db.query_row(sql, [key], |r| {
        Ok((row(r)?, PathBuf::from(r.get::<_, String>(9)?)))
    })
    .optional()
    .map_err(|e| format!("Exo couldn't look up this chat: {e}."))?
    .ok_or_else(|| "This chat isn't there any more.".to_string())
}
