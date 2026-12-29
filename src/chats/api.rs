//! What the Chats page asks for. Only the dashboard on this computer gets in.

use super::export::{export, Export};
use super::index::{self, Query};
use super::{resume, sources, Chat, Kind, Message};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the list may be behind the apps' own files.
const FRESH_FOR: Duration = Duration::from_secs(10);
const MESSAGES: usize = 80;
const MAX_MESSAGES: usize = 400;
/// Long tool output is cut, what people and models wrote only in extreme cases.
const TEXT_CHARS: usize = 100_000;
const SIDE_CHARS: usize = 4_000;

#[derive(Default)]
struct Job {
    running: bool,
    done: usize,
    total: usize,
    finished: Option<Instant>,
    problem: Option<String>,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn with_job<T>(change: impl FnOnce(&mut Job) -> T) -> T {
    let mut job = JOB.lock().unwrap_or_else(|e| e.into_inner());
    change(job.get_or_insert_with(Job::default))
}

/// Brings the list up to date in the background, unless it just was.
fn update_soon() {
    let start = with_job(|job| {
        let due = job.finished.is_none_or(|t| t.elapsed() > FRESH_FOR);
        let start = due && !job.running;
        if start {
            *job = Job {
                running: true,
                finished: job.finished,
                ..Job::default()
            };
        }
        start
    });
    if !start {
        return;
    }
    std::thread::spawn(|| {
        let read =
            || index::refresh(|done, total| with_job(|job| (job.done, job.total) = (done, total)));
        // A reader that panics must not leave the page waiting for ever.
        let result = std::panic::catch_unwind(read)
            .unwrap_or_else(|_| Err("Exo couldn't read one of your chats.".to_string()));
        with_job(|job| {
            job.running = false;
            job.finished = Some(Instant::now());
            job.problem = result.err();
        });
    });
}

fn answer(result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(message) => {
            let body = json!({ "ok": false, "message": message });
            (StatusCode::BAD_REQUEST, Json(body)).into_response()
        }
    }
}

async fn in_background(work: impl FnOnce() -> Result<Value, String> + Send + 'static) -> Response {
    let done = tokio::task::spawn_blocking(work).await;
    answer(done.unwrap_or_else(|_| Err("Exo couldn't read this chat.".to_string())))
}

/// Which skills were called. The page asks again and again, so new calls show up soon.
pub async fn skills(Json(ask): Json<super::skill_use::Ask>) -> Response {
    in_background(move || {
        update_soon();
        let mut body =
            serde_json::to_value(super::skill_use::overview(&ask)?).map_err(|e| e.to_string())?;
        body["ok"] = true.into();
        body["reading"] = with_job(|job| job.running).into();
        Ok(body)
    })
    .await
}

pub async fn list(Json(query): Json<Query>) -> Response {
    in_background(move || {
        update_soon();
        let page = index::search(&query)?;
        let (reading, problem) = with_job(|job| {
            let reading = job
                .running
                .then(|| json!({ "done": job.done, "total": job.total }));
            (reading, job.problem.clone())
        });
        let mut body = serde_json::to_value(page).map_err(|e| e.to_string())?;
        body["ok"] = true.into();
        body["reading"] = reading.unwrap_or(Value::Null);
        body["problem"] = problem.into();
        body["names"] = super::APPS
            .iter()
            .map(|(id, name)| json!([id, name]))
            .collect();
        body["terminal"] = cfg!(windows).into();
        Ok(body)
    })
    .await
}

#[derive(Debug, Deserialize)]
pub struct Read {
    key: i64,
    /// The first message to show. Without it, the end of the chat.
    from: Option<usize>,
    limit: Option<usize>,
}

fn shorten(message: &Message) -> Value {
    let limit = match message.kind {
        Kind::User | Kind::Assistant => TEXT_CHARS,
        _ => SIDE_CHARS,
    };
    let end = message.text.char_indices().nth(limit).map(|(i, _)| i);
    let mut out = json!({ "kind": message.kind, "at": message.at, "tool": message.tool });
    out["text"] = message.text[..end.unwrap_or(message.text.len())].into();
    out["cut"] = end.is_some().into();
    out
}

/// Said by a person or a model, rather than done in between.
pub(super) fn spoken(message: &Message) -> bool {
    matches!(message.kind, Kind::User | Kind::Assistant)
}

pub(super) fn load(key: i64) -> Result<(index::Row, Chat), String> {
    let (row, path) = index::get(key)?;
    let source = sources()
        .into_iter()
        .find(|s| s.app == row.app && s.path == path)
        .ok_or("This chat's file isn't there any more.")?;
    let chats = (source.read)(&path)
        .ok_or_else(|| format!("{} is using this chat's file. Try again.", row.app_name))?;
    let chat = chats
        .into_iter()
        .find(|c| c.id == row.id)
        .ok_or("This chat isn't there any more.")?;
    Ok((row, chat))
}

pub(super) fn read_chat(ask: &Read) -> Result<Value, String> {
    let (row, chat) = load(ask.key)?;
    let total = chat.messages.len();
    let limit = ask.limit.unwrap_or(MESSAGES).clamp(1, MAX_MESSAGES);
    let from = ask
        .from
        .unwrap_or_else(|| total.saturating_sub(limit))
        .min(total);
    let shown = &chat.messages[from..(from + limit).min(total)];
    Ok(json!({
        "ok": true,
        "chat": row,
        "from": from,
        "total": total,
        "messages": shown.iter().map(shorten).collect::<Vec<_>>(),
    }))
}

pub async fn read(Json(ask): Json<Read>) -> Response {
    in_background(move || read_chat(&ask)).await
}

pub async fn save(Json(ask): Json<Export>) -> Response {
    in_background(move || export(&ask)).await
}

pub async fn open(Json(ask): Json<Read>) -> Response {
    in_background(move || {
        let (row, _) = index::get(ask.key)?;
        let (words, folder) = resume::check(&row.app, &row.id, row.folder.as_deref())?;
        resume::open_terminal(&words, &folder)?;
        Ok(json!({ "ok": true, "message": format!("Opened in a terminal: {}", words.join(" ")) }))
    })
    .await
}
