//! Optional exact-response cache for repeated local inference requests.
//!
//! This is deliberately conservative: it caches only successful POSTs, never
//! when Privacy Guard is active, respects `Cache-Control: no-store/no-cache`
//! and `X-Exo-Cache: bypass`, and stores opaque response bytes under a
//! SHA-256 key. It is not a semantic cache and does not claim to extend an
//! upstream provider's own prompt cache.

use crate::config::linked;
use crate::{config::ProxyConfig, proxy::AppState};
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::Response,
    Json,
};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

pub const MAX_CACHED_BODY: usize = 8 * 1024 * 1024;
const META_LIMIT: u64 = 32 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    version: u8,
    status: u16,
    content_type: String,
    created: u64,
    expires: u64,
    bytes: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// A settings value names a bucket, never a path. In particular, changing the
// setting must not grant deletion authority anywhere else on the filesystem.
pub fn validate_namespace(name: &str) -> Result<(), &'static str> {
    let name = name.trim();
    let upper = name.to_ascii_uppercase();
    if name.len() > 64
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || matches!(upper.as_str(), "AUX" | "NUL" | "CON" | "PRN")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit())
    {
        return Err("Use a cache name of up to 64 letters, digits, underscores or hyphens, not a path or device name.");
    }
    Ok(())
}

fn directory(data: &Path, name: &str) -> Result<PathBuf, &'static str> {
    validate_namespace(name)?;
    let mut path = data.to_owned();
    for component in ["", "external-cache", name.trim()] {
        if !component.is_empty() {
            path.push(component);
        }
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() && !linked(&m) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err("The cache requires a local, non-linked application folder."),
        }
    }
    Ok(path)
}

// Serialize body/metadata replacement, pruning and reads without holding an
// async runtime thread (or opening one disk worker per concurrent request).
async fn disk<T: Send + 'static>(
    name: String,
    work: impl FnOnce(&Path) -> T + Send + 'static,
) -> Result<T, &'static str> {
    static IO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = IO.acquire().await.map_err(|_| "Cache unavailable.")?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let dir = directory(&crate::config::data_dir(), &name)?;
        Ok(work(&dir))
    })
    .await
    .map_err(|_| "Cache worker stopped.")?
}

fn read_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if linked(&meta) || !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn ttl(cfg: &ProxyConfig) -> u64 {
    cfg.external_cache_ttl_seconds.clamp(30, 7 * 24 * 3600)
}

fn max_entries(cfg: &ProxyConfig) -> usize {
    cfg.external_cache_max_entries.clamp(1, 5000)
}

fn request_bypasses(headers: &HeaderMap) -> bool {
    headers
        .get_all("x-exo-cache")
        .iter()
        .any(|v| v.as_bytes().eq_ignore_ascii_case(b"bypass"))
        || headers.get_all(header::CACHE_CONTROL).iter().any(|v| {
            v.to_str().map_or(true, |v| {
                let v = v.to_ascii_lowercase();
                v.contains("no-store") || v.contains("no-cache")
            })
        })
}

/// Hash the resolved route, policy, credentials and exact request. Only the
/// digest is persisted. Include repeated headers in their original order.
pub fn cache_key(
    cfg: &ProxyConfig,
    pid: &str,
    model: &str,
    subpath: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Option<String> {
    if !cfg.external_cache_enabled
        || cfg.privacy_filter_enabled
        || request_bypasses(headers)
        || validate_namespace(&cfg.external_cache_dir).is_err()
    {
        return None;
    }
    let entry = cfg.providers.get(pid)?;
    if crate::decache::effective_mode(cfg, entry) != crate::decache::Mode::Off {
        return None;
    }
    let mut input = b"exo-external-cache-v2\0".to_vec();
    serde_json::to_writer(
        &mut input,
        &(
            pid,
            model,
            entry,
            cfg.sessions.slots(pid, entry),
            &cfg.blocked_models,
            subpath,
            uri.to_string(),
            &cfg.session_filter_mode,
            cfg.session_rotate_after,
        ),
    )
    .ok()?;
    let mut names: Vec<_> = headers.keys().collect();
    names.sort_unstable_by_key(|name| name.as_str());
    for name in names {
        for value in headers.get_all(name) {
            input.push(0);
            input.extend_from_slice(name.as_str().as_bytes());
            input.push(b'=');
            input.extend_from_slice(value.as_bytes());
        }
    }
    input.push(0);
    input.extend_from_slice(body);
    Some(crate::updater::sha256_hex(&input))
}

fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn meta_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.meta.json"))
}
fn body_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.body"))
}

fn read_meta(dir: &Path, key: &str) -> Option<Meta> {
    if !valid_key(key) {
        return None;
    }
    let raw = read_limited(&meta_path(dir, key), META_LIMIT)?;
    serde_json::from_slice(&raw).ok()
}

fn expired(meta: &Meta) -> bool {
    meta.expires <= now_secs()
}

fn remove_entry(dir: &Path, key: &str) -> usize {
    [meta_path(dir, key), body_path(dir, key)]
        .iter()
        .filter(|path| {
            fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !linked(&m))
                && fs::remove_file(path).is_ok()
        })
        .count()
}

fn read_entry(dir: &Path, key: &str) -> Option<(Meta, Vec<u8>)> {
    let meta = read_meta(dir, key)?;
    if expired(&meta)
        || meta.version != 1
        || meta.status != 200
        || meta.bytes > MAX_CACHED_BODY as u64
    {
        remove_entry(dir, key);
        return None;
    }
    let bytes = read_limited(&body_path(dir, key), meta.bytes)?;
    if bytes.len() as u64 != meta.bytes || !complete_response(&meta.content_type, &bytes) {
        remove_entry(dir, key);
        return None;
    }
    Some((meta, bytes))
}

pub async fn lookup(state: &AppState, cfg: &ProxyConfig, key: &str) -> Option<Response> {
    if !cfg.external_cache_enabled || cfg.privacy_filter_enabled || !valid_key(key) {
        return None;
    }
    let key = key.to_owned();
    let Some((meta, bytes)) = disk(cfg.external_cache_dir.clone(), move |dir| {
        read_entry(dir, &key)
    })
    .await
    .ok()
    .flatten() else {
        state
            .external_cache_misses
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return None;
    };
    state
        .external_cache_hits
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut builder = Response::builder().status(StatusCode::from_u16(meta.status).ok()?);
    if let Ok(value) = HeaderValue::from_str(&meta.content_type) {
        builder = builder.header(header::CONTENT_TYPE, value);
    }
    builder
        .header("x-exo-cache", "HIT")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .ok()
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn prune(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut live = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = name.strip_suffix(".meta.json") else {
            continue;
        };
        if !valid_key(key) {
            continue;
        }
        let Some(meta) = read_meta(dir, key) else {
            continue;
        };
        if expired(&meta) {
            remove_entry(dir, key);
        } else {
            live.push((meta.created, key.to_owned()));
        }
    }
    live.sort_unstable();
    let discard = live.len().saturating_sub(keep);
    for (_, key) in live.into_iter().take(discard) {
        remove_entry(dir, &key);
    }
}

fn store_entry(
    dir: &Path,
    key: &str,
    status: u16,
    content_type: &str,
    bytes: &[u8],
    ttl_secs: u64,
    max: usize,
) -> Result<(), String> {
    if !valid_key(key) || bytes.is_empty() || bytes.len() > MAX_CACHED_BODY {
        return Err("response is not cacheable".into());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let created = now_secs();
    let meta = Meta {
        version: 1,
        status,
        content_type: content_type.to_owned(),
        created,
        expires: created.saturating_add(ttl_secs),
        bytes: bytes.len() as u64,
    };
    let tag = uuid::Uuid::new_v4();
    let tmp_body = dir.join(format!(".exo-cache-{tag}.body.tmp"));
    let tmp_meta = dir.join(format!(".exo-cache-{tag}.meta.tmp"));
    let meta_bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
    if meta_bytes.len() as u64 > META_LIMIT {
        return Err("cache metadata is too large".into());
    }
    if let Err(e) = write_private(&tmp_body, bytes) {
        let _ = fs::remove_file(&tmp_body);
        return Err(e.to_string());
    }
    if let Err(message) = write_private(&tmp_meta, &meta_bytes) {
        let _ = fs::remove_file(&tmp_body);
        let _ = fs::remove_file(&tmp_meta);
        return Err(message.to_string());
    }
    if let Err(e) = fs::rename(&tmp_body, body_path(dir, key)) {
        let _ = fs::remove_file(&tmp_body);
        let _ = fs::remove_file(&tmp_meta);
        return Err(e.to_string());
    }
    if let Err(e) = fs::rename(&tmp_meta, meta_path(dir, key)) {
        let _ = fs::remove_file(&tmp_meta);
        let _ = fs::remove_file(body_path(dir, key));
        return Err(e.to_string());
    }
    prune(dir, max);
    Ok(())
}

// A transport EOF can still be an application error or an incomplete SSE
// stream, especially when the proxy has already sent HTTP 200.
fn complete_response(content_type: &str, bytes: &[u8]) -> bool {
    if !content_type.contains("text/event-stream") {
        return serde_json::from_slice::<Value>(bytes).is_ok_and(|value| {
            (value.is_object() || value.is_array())
                && !crate::proxy::streams::failed(&value)
                && value["status"] != "incomplete"
                && value.as_array().is_none_or(|items| {
                    items.iter().any(|v| {
                        v["candidates"]
                            .as_array()
                            .is_some_and(|c| c.iter().any(|item| item["finishReason"].is_string()))
                    })
                })
        });
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut done = false;
    for line in text.lines() {
        if crate::proxy::streams::failure_event(line) {
            return false;
        }
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            done = true;
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        if crate::proxy::streams::failed(&value) {
            return false;
        }
        match value["type"].as_str() {
            Some("error" | "response.failed" | "response.incomplete" | "response.cancelled") => {
                return false
            }
            Some("response.completed" | "message_stop") => done = true,
            _ => {}
        }
        done |= value["candidates"].as_array().is_some_and(|candidates| {
            candidates
                .iter()
                .any(|candidate| candidate["finishReason"].is_string())
        });
    }
    done
}

/// Tee a successful response through the cache. Streaming clients keep
/// receiving chunks as they arrive; the response is only written after a
/// complete, within-limit stream. The cache stores the exact bytes, including
/// SSE framing, so a hit can be replayed to the same client protocol.
pub async fn capture(
    state: Arc<AppState>,
    (key, name): (String, String),
    response: Response,
) -> Response {
    let cfg = state.config_snapshot();
    if !cfg.external_cache_enabled
        || cfg.privacy_filter_enabled
        || cfg.external_cache_dir != name
        || response.status() != StatusCode::OK
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    parts
        .headers
        .insert("x-exo-cache", HeaderValue::from_static("MISS"));
    let ttl_secs = ttl(&cfg);
    let max = max_entries(&cfg);
    let state_for_task = state.clone();
    let stream = body.into_data_stream();
    let (tx, rx) = mpsc::channel::<Result<Bytes, axum::Error>>(32);
    tokio::spawn(async move {
        let mut stream = stream;
        let mut captured = Vec::new();
        let mut keep = true;
        while let Some(chunk) = tokio::select! {
            _ = tx.closed() => return,
            next = stream.next() => next,
        } {
            match chunk {
                Ok(bytes) => {
                    if keep {
                        if captured.len().saturating_add(bytes.len()) <= MAX_CACHED_BODY {
                            captured.extend_from_slice(&bytes);
                        } else {
                            keep = false;
                            captured.clear();
                        }
                    }
                    if tx.send(Ok(bytes)).await.is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(error)).await;
                    return;
                }
            }
        }
        // A slow disk or prune must not delay the end of the client stream.
        drop(tx);
        if !keep {
            return;
        }
        let writer = state_for_task.clone();
        let result = disk(name.clone(), move |dir| {
            let current = writer.config_snapshot();
            if !current.external_cache_enabled
                || current.privacy_filter_enabled
                || current.external_cache_dir != name
                || !complete_response(&content_type, &captured)
            {
                return Ok(false);
            }
            store_entry(dir, &key, 200, &content_type, &captured, ttl_secs, max).map(|_| true)
        })
        .await;
        match result {
            Ok(Ok(true)) => {
                state_for_task
                    .external_cache_writes
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(Ok(false)) => {}
            _ => crate::config::trace_line("CACHE_STORE_SKIP  | cache unavailable"),
        }
    });
    Response::from_parts(parts, Body::from_stream(ReceiverStream::new(rx)))
}

pub async fn api_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config_snapshot();
    let result = disk(cfg.external_cache_dir.clone(), |dir| {
        let mut entries = 0usize;
        let mut bytes = 0u64;
        if let Ok(items) = fs::read_dir(&dir) {
            for entry in items.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(key) = name.strip_suffix(".meta.json") else {
                    continue;
                };
                if !valid_key(key) {
                    continue;
                }
                if let Some(meta) = read_meta(&dir, key) {
                    if !expired(&meta) {
                        entries += 1;
                        bytes = bytes.saturating_add(meta.bytes);
                    }
                }
            }
        }
        (dir.to_owned(), entries, bytes)
    })
    .await;
    let (dir, entries, bytes) = match result {
        Ok(info) => info,
        Err(message) => return Json(json!({"ok":false, "message":message})),
    };
    Json(json!({
        "ok": true,
        "enabled": cfg.external_cache_enabled,
        "directory": dir,
        "entries": entries,
        "bytes": bytes,
        "ttl_seconds": ttl(&cfg),
        "max_entries": max_entries(&cfg),
        "hits": state.external_cache_hits.load(std::sync::atomic::Ordering::Relaxed),
        "misses": state.external_cache_misses.load(std::sync::atomic::Ordering::Relaxed),
        "writes": state.external_cache_writes.load(std::sync::atomic::Ordering::Relaxed),
    }))
}

pub async fn api_clear(State(state): State<Arc<AppState>>) -> Json<Value> {
    match disk(state.config_snapshot().external_cache_dir.clone(), |dir| {
        (dir.to_owned(), clear_entries(dir))
    })
    .await
    {
        Ok((dir, removed)) => Json(json!({"ok":true,"removed":removed,"directory":dir})),
        Err(message) => Json(json!({"ok":false, "message":message})),
    }
}

fn clear_entries(dir: &Path) -> usize {
    let mut removed = 0usize;
    // The configured directory may be shared with unrelated files. Require
    // a recognized metadata record before touching either half of a pair.
    if let Ok(items) = fs::read_dir(dir) {
        for entry in items.flatten() {
            let name = entry.file_name();
            let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".meta.json")) else {
                continue;
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_file())
                || !read_meta(dir, key).is_some_and(|m| m.version == 1)
            {
                continue;
            }
            removed += remove_entry(dir, key);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_names_are_not_filesystem_paths() {
        let data = std::env::temp_dir().join(format!("exo-ns-{}", uuid::Uuid::new_v4()));
        let root = data.join("external-cache");
        for bad in [
            "..",
            "../outside",
            r"C:\cache",
            "C:foo",
            r"\\share",
            "a/b",
            "/absolute",
            "LPT1",
            "nul",
        ] {
            assert!(directory(&data, bad).is_err(), "{bad}");
        }
        assert_eq!(directory(&data, "").unwrap(), root);
        assert_eq!(
            directory(&data, "demo-bucket_1").unwrap(),
            root.join("demo-bucket_1")
        );
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("file"), b"keep").unwrap();
        assert!(directory(&data, "file").is_err());
        assert!(read_limited(&root.join("file"), 2).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, root.join("link")).unwrap();
            assert!(directory(&data, "link").is_err());
            std::os::unix::fs::symlink(root.join("file"), root.join("linked-file")).unwrap();
            assert!(read_limited(&root.join("linked-file"), 100).is_none());
        }
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn clearing_only_removes_recognized_pairs_in_shared_folders() {
        let dir = std::env::temp_dir().join(format!("exo-clear-{}", uuid::Uuid::new_v4()));
        let key = "a".repeat(64);
        store_entry(&dir, &key, 200, "application/json", b"{}", 60, 10).unwrap();
        let unrelated = [
            dir.join("notes.body"),
            dir.join("notes.meta.json"),
            dir.join(".exo-cache-user-backup"),
            meta_path(&dir, &"b".repeat(64)),
            body_path(&dir, &"b".repeat(64)),
        ];
        for path in &unrelated {
            fs::write(path, "keep").unwrap();
        }
        assert_eq!(clear_entries(&dir), 2);
        assert!(!body_path(&dir, &key).exists());
        assert!(!meta_path(&dir, &key).exists());
        for path in unrelated {
            assert_eq!(fs::read_to_string(path).unwrap(), "keep");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_requires_complete_successful_protocol_responses() {
        let sse = |s: &str| complete_response("text/event-stream", s.as_bytes());
        assert!(!sse("data: {\"type\":\"response.created\"}\n\n"));
        assert!(!sse(
            "event: response.cancelled\ndata: {}\n\ndata: [DONE]\n\n"
        ));
        assert!(!sse("data: {\"error\":{}}\n\ndata: [DONE]\n\n"));
        assert!(!sse(
            "data: {\"type\":\"response.failed\"}\n\ndata: [DONE]\n\n"
        ));
        assert!(sse("data: {\"type\":\"response.completed\"}\n\n"));
        assert!(sse("data: {\"type\":\"message_stop\"}\r\n\r\n"));
        assert!(sse(
            "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n"
        ));
        assert!(sse("data: {\"choices\":[]}\n\ndata: [DONE]\n\n"));
        assert!(!complete_response(
            "application/json",
            br#"{"error":"bad"}"#
        ));
        assert!(!complete_response("application/json", b"{"));
        assert!(complete_response("application/json", br#"{"output":[]}"#));
        assert!(!complete_response(
            "application/json",
            br#"[{"candidates":[]},{"error":{}}]"#
        ));
        assert!(!complete_response(
            "application/json",
            br#"[{"candidates":[{"content":{}}]}]"#
        ));
        assert!(complete_response(
            "application/json",
            br#"[{"candidates":[{"finishReason":"STOP"}]}]"#
        ));
    }

    #[test]
    fn keys_separate_accounts_models_and_policy_and_respect_bypasses() {
        let mut cfg: ProxyConfig = serde_json::from_value(json!({
            "external_cache_enabled":true,
            "providers":{"p":{"name":"P","base_url":"https://example.test","keys":["test"]}}
        }))
        .unwrap();
        let mut headers = HeaderMap::new();
        let key = |cfg: &ProxyConfig, model, h: &HeaderMap| {
            cache_key(
                cfg,
                "p",
                model,
                "responses",
                &Uri::from_static("/v1/responses"),
                h,
                b"{}",
            )
        };
        let first = key(&cfg, "a", &headers).unwrap();
        assert_ne!(first, key(&cfg, "A", &headers).unwrap());
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("test"));
        assert_ne!(first, key(&cfg, "a", &headers).unwrap());
        headers.clear();
        cfg.blocked_models.push("b".into());
        assert_ne!(first, key(&cfg, "a", &headers).unwrap());
        cfg.privacy_filter_enabled = true;
        assert_eq!(key(&cfg, "a", &headers), None);
        cfg.privacy_filter_enabled = false;
        cfg.decacher_enabled = true;
        assert_eq!(key(&cfg, "a", &headers), None);
        cfg.providers.get_mut("p").unwrap().decacher_mode = "off".into();
        assert!(key(&cfg, "a", &headers).is_some());
        headers.append(header::CACHE_CONTROL, HeaderValue::from_static("private"));
        headers.append(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        assert_eq!(key(&cfg, "a", &headers), None);
    }

    #[test]
    fn cache_entries_round_trip_and_expire() {
        let dir = std::env::temp_dir().join(format!("exo-cache-test-{}", uuid::Uuid::new_v4()));
        let key = "a".repeat(64);
        store_entry(
            &dir,
            &key,
            200,
            "application/json",
            br#"{"ok":true}"#,
            600,
            3,
        )
        .unwrap();
        let meta = read_meta(&dir, &key).unwrap();
        assert_eq!(meta.status, 200);
        assert_eq!(fs::read(body_path(&dir, &key)).unwrap(), br#"{"ok":true}"#);
        let mut expired_meta = meta;
        expired_meta.expires = 0;
        fs::write(
            meta_path(&dir, &key),
            serde_json::to_vec(&expired_meta).unwrap(),
        )
        .unwrap();
        prune(&dir, 3);
        assert!(read_meta(&dir, &key).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_limit_keeps_newest_entries() {
        let dir = std::env::temp_dir().join(format!("exo-cache-limit-{}", uuid::Uuid::new_v4()));
        for i in 0..4u8 {
            let key = format!("{:064x}", i + 1);
            store_entry(&dir, &key, 200, "application/json", &[i], 600, 2).unwrap();
        }
        prune(&dir, 2);
        let metas = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".meta.json"))
            .count();
        assert_eq!(metas, 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
