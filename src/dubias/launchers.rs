//! Real local clients, disposable homes and a single-request loopback bridge.
//! Provider credentials stay in Exo. Children receive only an ephemeral bridge key.
use super::*;
use axum::{
    http::{HeaderMap, StatusCode, Uri},
    response::{Html, IntoResponse, Response},
};
use plan::Execution;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::{io::AsyncWriteExt, process::Command};
#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
pub(super) struct Installed {
    execution: Execution,
    available: bool,
    version: String,
}

#[cfg(any(unix, test))]
fn native_header(header: [u8; 4]) -> bool {
    matches!(
        header,
        [0x7f, b'E', b'L', b'F']
            | [0xfe, 0xed, 0xfa, 0xce | 0xcf]
            | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
            | [0xca, 0xfe, 0xba, 0xbe | 0xbf]
            | [0xbe | 0xbf, 0xba, 0xfe, 0xca]
    )
}

fn native_program(path: &Path) -> bool {
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut header = [0; 4];
        std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut header))
            .is_ok()
            && native_header(header)
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

fn candidates(execution: Execution) -> Vec<PathBuf> {
    let name = match execution {
        Execution::Codex => "codex",
        Execution::Claude => "claude",
        Execution::Chromium => "chromium",
        Execution::Curl => "curl",
        Execution::Direct => return vec![],
    };
    let names: &[&str] = if execution == Execution::Chromium {
        &[
            "chromium",
            "chromium-browser",
            "google-chrome",
            "chrome",
            "msedge",
        ]
    } else {
        &[name]
    };
    let mut paths = vec![];
    for var in match execution {
        Execution::Codex => &["CODEX_CLI_PATH"][..],
        Execution::Chromium => &["CHROME_BIN"][..],
        _ => &[],
    } {
        if let Some(path) = std::env::var_os(var) {
            paths.push(PathBuf::from(path));
        }
    }
    let search = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&search).filter(|p| p.is_absolute()) {
        for name in names {
            paths.push(dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
        }
    }
    let home = crate::config::home_dir();
    paths.push(
        home.join(".local/bin")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
    );
    #[cfg(windows)]
    {
        if execution == Execution::Chromium {
            for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
                if let Some(base) = std::env::var_os(root) {
                    for rel in [
                        "Google/Chrome/Application/chrome.exe",
                        "Microsoft/Edge/Application/msedge.exe",
                    ] {
                        paths.push(PathBuf::from(&base).join(rel));
                    }
                }
            }
        }
        if execution == Execution::Codex {
            // Discover native payloads rather than invoking npm shell shims.
            let arch = if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            };
            let triple = if cfg!(target_arch = "aarch64") {
                "aarch64-pc-windows-msvc"
            } else {
                "x86_64-pc-windows-msvc"
            };
            if let Some(appdata) = std::env::var_os("APPDATA") {
                let prefix = PathBuf::from(appdata).join("npm/node_modules/@openai");
                for root in [prefix.clone(), prefix.join("codex/node_modules/@openai")] {
                    paths.push(root.join(format!(
                        "codex-win32-{arch}/vendor/{triple}/codex/codex.exe"
                    )));
                    paths.push(
                        root.join(format!("codex-win32-{arch}/vendor/{triple}/bin/codex.exe")),
                    );
                }
                paths.push(prefix.join(format!("codex/vendor/{triple}/codex/codex.exe")));
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let packages = PathBuf::from(local).join("Microsoft/WindowsApps");
                if let Ok(entries) = std::fs::read_dir(packages) {
                    for entry in entries.flatten().take(512) {
                        if entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("OpenAI.Codex_")
                        {
                            paths.push(entry.path().join("codex.exe"));
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if execution == Execution::Codex {
        paths.push("/Applications/Codex.app/Contents/Resources/codex".into());
    }
    #[cfg(target_os = "macos")]
    if execution == Execution::Chromium {
        paths.extend([
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ]);
    }
    #[cfg(target_os = "linux")]
    if execution == Execution::Chromium {
        // Distribution launchers are commonly shell scripts. Launch only their
        // native payloads, or a native executable explicitly selected by CHROME_BIN.
        paths.extend([
            PathBuf::from("/usr/lib/chromium/chromium"),
            PathBuf::from("/usr/lib/chromium-browser/chromium-browser"),
            PathBuf::from("/opt/google/chrome/chrome"),
            PathBuf::from("/opt/microsoft/msedge/msedge"),
        ]);
    }
    let mut seen = HashSet::new();
    paths.retain(|p| native_program(p) && seen.insert(p.clone()));
    paths
}

fn isolated(program: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    for name in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "LANG",
        "LC_ALL",
        "SystemDrive",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ALLUSERSPROFILE",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "OS",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    for (name, relative) in [
        ("HOME", ""),
        ("USERPROFILE", ""),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("TMP", "temp"),
        ("TEMP", "temp"),
        ("TMPDIR", "temp"),
        ("CODEX_HOME", ".codex"),
        ("CLAUDE_CONFIG_DIR", ".claude"),
    ] {
        let path = home.join(relative);
        let _ = std::fs::create_dir_all(&path);
        cmd.env(name, path);
    }
    cmd.env("NO_COLOR", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .current_dir(home)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

async fn process(mut cmd: Command, input: &[u8], limit: Duration) -> Result<Vec<u8>, &'static str> {
    let mut child = cmd.spawn().map_err(|_| "Headless client could not start")?;
    let _scope = crate::app_plugins::CommandScope::attach(&mut child)
        .map_err(|_| "Cannot supervise headless client")?;
    let mut stdin = child.stdin.take().ok_or("Missing client input")?;
    let stdout = child.stdout.take().ok_or("Missing client output")?;
    let stderr = child.stderr.take().ok_or("Missing client diagnostics")?;
    let work = async {
        let write = async {
            stdin.write_all(input).await?;
            stdin.shutdown().await
        };
        let (status, out, _, _) = tokio::try_join!(
            child.wait(),
            crate::plugins::read_limited(stdout),
            crate::plugins::read_limited(stderr),
            write
        )
        .map_err(|_| "Headless client output exceeded limits or could not be read")?;
        if !status.success() {
            return Err("Headless client exited without a usable answer");
        }
        Ok(out)
    };
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| "Headless client timed out")?
}

async fn discover(execution: Execution) -> Result<(PathBuf, String), &'static str> {
    type Found = Result<(PathBuf, String), &'static str>;
    static CACHE: OnceLock<tokio::sync::Mutex<HashMap<Execution, (Instant, Found)>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, result)) = cache.lock().await.get(&execution) {
        if at.elapsed() < Duration::from_secs(60) {
            return result.clone();
        }
    }
    let result = tokio::time::timeout(Duration::from_secs(20), discover_uncached(execution))
        .await
        .unwrap_or(Err("Client detection timed out"));
    cache
        .lock()
        .await
        .insert(execution, (Instant::now(), result.clone()));
    result
}

async fn discover_uncached(execution: Execution) -> Result<(PathBuf, String), &'static str> {
    let home = tempfile::tempdir().map_err(|_| "Cannot create temporary client home")?;
    let mut paths = candidates(execution);
    #[cfg(windows)]
    if execution == Execution::Codex {
        // Registered MSIX packages may live on another drive. Bound the native
        // metadata query like every other child, including on cancellation.
        if let Some(root) = std::env::var_os("SystemRoot") {
            let program =
                PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
            let mut cmd = isolated(&program, home.path());
            cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", "Get-AppxPackage -Name OpenAI.Codex | Select-Object -ExpandProperty InstallLocation"]);
            if let Ok(out) = process(cmd, &[], Duration::from_secs(6)).await {
                paths.extend(
                    String::from_utf8_lossy(&out)
                        .lines()
                        .map(|line| PathBuf::from(line.trim()).join("app/resources/codex.exe"))
                        .filter(|p| p.is_absolute() && p.is_file()),
                );
            }
        }
    }
    for path in paths.into_iter().take(24) {
        let mut cmd = isolated(&path, home.path());
        let checked = if execution == Execution::Chromium {
            // Windows Chrome can open a real window for --version. Verify a
            // fresh headless target, then terminate only this invocation.
            browser_args(&mut cmd, home.path());
            cmd.arg("about:blank");
            browser(
                cmd,
                home.path(),
                "about:blank",
                false,
                Duration::from_secs(8),
            )
            .await
        } else {
            if execution == Execution::Curl {
                cmd.arg("--disable");
            }
            cmd.arg("--version");
            process(cmd, &[], Duration::from_secs(8)).await
        };
        let version = match checked {
            Ok(version) => version,
            Err(error) => {
                #[cfg(test)]
                eprintln!("Client detection {execution:?}: {error}");
                let _ = error;
                continue;
            }
        };
        let version = if execution == Execution::Chromium {
            "Isolated Chromium launch verified".into()
        } else {
            String::from_utf8_lossy(&version)
                .trim()
                .chars()
                .take(120)
                .collect::<String>()
        };
        if execution.harness() {
            let mut cmd = isolated(&path, home.path());
            if execution == Execution::Codex {
                cmd.arg("exec");
            }
            cmd.arg("--help");
            let Ok(help) = process(cmd, &[], Duration::from_secs(8)).await else {
                continue;
            };
            let help = String::from_utf8_lossy(&help);
            let required: &[&str] = if execution == Execution::Codex {
                &[
                    "--ephemeral",
                    "--output-last-message",
                    "--sandbox",
                    "--skip-git-repo-check",
                ]
            } else {
                &[
                    "--bare",
                    "--print",
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--tools",
                    "--output-format",
                ]
            };
            if !required.iter().all(|flag| help.contains(flag)) {
                continue;
            }
        }
        return Ok((path, version));
    }
    Err("No compatible headless client detected; install/update it or select another execution mode")
}

pub(super) async fn available() -> Json<Value> {
    let items = futures_util::future::join_all(
        [
            Execution::Chromium,
            Execution::Codex,
            Execution::Claude,
            Execution::Curl,
        ]
        .into_iter()
        .map(|execution| async move {
            let found = discover(execution).await;
            Installed {
                execution,
                available: found.is_ok(),
                version: found.map(|(_, v)| v).unwrap_or_default(),
            }
        }),
    )
    .await;
    Json(json!({"ok":true,"items":items}))
}

fn browser_args(cmd: &mut Command, home: &Path) {
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-extensions",
        "--disable-sync",
        "--remote-debugging-port=0",
        "--no-proxy-server",
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1",
    ])
    .arg(format!(
        "--user-data-dir={}",
        home.join("browser").display()
    ));
}

async fn browser(
    mut cmd: Command,
    home: &Path,
    expected: &str,
    complete: bool,
    limit: Duration,
) -> Result<Vec<u8>, &'static str> {
    let mut child = cmd.spawn().map_err(|_| "Browser could not start")?;
    let _scope = crate::app_plugins::CommandScope::attach(&mut child)
        .map_err(|_| "Cannot supervise browser")?;
    drop(child.stdin.take());
    let stdout = child.stdout.take().ok_or("Missing browser output")?;
    let stderr = child.stderr.take().ok_or("Missing browser diagnostics")?;
    let observe = async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| "Browser observer unavailable")?;
        let file = home.join("browser/DevToolsActivePort");
        loop {
            if let Ok(text) = std::fs::read_to_string(&file) {
                if let Some(port) = text
                    .lines()
                    .next()
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|n| *n > 0)
                {
                    if let Ok(response) = client
                        .get(format!("http://127.0.0.1:{port}/json/list"))
                        .send()
                        .await
                    {
                        if let Some(value) = crate::reply::json(response, 64 * 1024).await {
                            if complete
                                && value.as_array().is_some_and(|pages| {
                                    pages.iter().any(|p| {
                                        p["type"] == "page"
                                            && p["url"] == expected
                                            && p["title"] == "EXO_AUDIT_FAILED"
                                    })
                                })
                            {
                                return Err("Browser received an unsuccessful audit response");
                            }
                            if value.as_array().is_some_and(|pages| {
                                pages.iter().any(|p| {
                                    p["type"] == "page"
                                        && p["url"] == expected
                                        && (!complete || p["title"] == "EXO_AUDIT_COMPLETE")
                                })
                            }) {
                                return Ok(Vec::new());
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    };
    let exited = async {
        let _ = tokio::try_join!(
            child.wait(),
            crate::plugins::read_limited(stdout),
            crate::plugins::read_limited(stderr)
        );
        Err("Browser exited before completing its audit")
    };
    tokio::time::timeout(limit, async {
        tokio::select! { result = observe => result, result = exited => result }
    })
    .await
    .map_err(|_| "Browser audit timed out")?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Error {
    Http(u16),
    Limited(super::throttle::Rejection),
    Invalid(&'static str),
    Transport,
    Unavailable(&'static str),
}

impl From<&'static str> for Error {
    fn from(message: &'static str) -> Self {
        Self::Unavailable(message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(n) => write!(f, "HTTP {n} from the provider."),
            Self::Limited(r) => write!(f, "HTTP {}: provider throttled the audit request.", r.code),
            Self::Invalid(message) | Self::Unavailable(message) => f.write_str(message),
            Self::Transport => f.write_str("Headless request timed out or could not complete."),
        }
    }
}

struct Bridge {
    client: reqwest::Client,
    url: String,
    headers: reqwest::header::HeaderMap,
    body: Value,
    api: Api,
    execution: Execution,
    count: bool,
    key: String,
    used: AtomicBool,
    captured: Mutex<Option<Result<(Value, Reply), Error>>>,
    cancel: watch::Receiver<bool>,
    control: Option<super::throttle::Control>,
}

struct Server(tokio::task::JoinHandle<()>, Option<watch::Sender<bool>>);
impl Drop for Server {
    fn drop(&mut self) {
        if let Some(cancel) = &self.1 {
            let _ = cancel.send(true);
        }
        self.0.abort();
    }
}

fn event_text(event: &str, value: &Value) -> String {
    format!("event: {event}\ndata: {value}\n\n")
}

fn client_stream(api: Api, v: &Value, reply: &Reply) -> String {
    if api == Api::Responses {
        let mut v = v.clone();
        v["id"] = json!("resp_exo_audit");
        v["object"] = json!("response");
        let item = json!({"id":"msg_exo_audit","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":reply.text,"annotations":[]}]});
        v["output"] = json!([item]);
        let mut start = v.clone();
        start["status"] = json!("in_progress");
        start["output"] = json!([]);
        event_text(
            "response.created",
            &json!({"type":"response.created","response":start,"sequence_number":0}),
        ) + &event_text(
            "response.output_item.added",
            &json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_exo_audit","type":"message","role":"assistant","status":"in_progress","content":[]},"sequence_number":1}),
        ) + &event_text(
            "response.content_part.added",
            &json!({"type":"response.content_part.added","item_id":"msg_exo_audit","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]},"sequence_number":2}),
        ) + &event_text(
            "response.output_text.delta",
            &json!({"type":"response.output_text.delta","item_id":"msg_exo_audit","output_index":0,"content_index":0,"delta":reply.text,"sequence_number":3}),
        ) + &event_text(
            "response.output_text.done",
            &json!({"type":"response.output_text.done","item_id":"msg_exo_audit","output_index":0,"content_index":0,"text":reply.text,"sequence_number":4}),
        ) + &event_text(
            "response.output_item.done",
            &json!({"type":"response.output_item.done","output_index":0,"item":item,"sequence_number":5}),
        ) + &event_text(
            "response.completed",
            &json!({"type":"response.completed","response":v,"sequence_number":6}),
        )
    } else {
        event_text(
            "message_start",
            &json!({"type":"message_start","message":{"id":"msg_exo_audit","type":"message","role":"assistant","model":reply.reported,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":reply.usage.input,"output_tokens":0}}}),
        ) + &event_text(
            "content_block_start",
            &json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ) + &event_text(
            "content_block_delta",
            &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":reply.text}}),
        ) + &event_text(
            "content_block_stop",
            &json!({"type":"content_block_stop","index":0}),
        ) + &event_text(
            "message_delta",
            &json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":reply.usage.output}}),
        ) + &event_text("message_stop", &json!({"type":"message_stop"}))
    }
}

async fn request(
    State(bridge): State<Arc<Bridge>>,
    uri: Uri,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let expected = format!(
        "/{}/{}",
        bridge.key,
        match bridge.api {
            Api::Responses => "v1/responses",
            Api::Messages => "v1/messages",
            _ => "request",
        }
    );
    if uri.path() != expected && uri.path() != format!("/{}/request", bridge.key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let authorized = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s == format!("Bearer {}", bridge.key))
        || headers
            .get("x-api-key")
            .is_some_and(|v| v == bridge.key.as_str())
        || headers
            .get("x-exo-audit")
            .is_some_and(|v| v == bridge.key.as_str());
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if bridge.used.swap(true, Ordering::SeqCst) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "One request per audit invocation",
        )
            .into_response();
    }
    let stream = body["stream"] == true;
    if bridge.execution.harness() {
        let Some(map) = body.as_object_mut() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        for key in [
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "previous_response_id",
            "include",
        ] {
            map.remove(key);
        }
        map.insert("stream".into(), json!(false));
        map.insert("model".into(), bridge.body["model"].clone());
        for key in ["reasoning", "thinking", "output_config"] {
            if let Some(value) = bridge.body.get(key) {
                map.insert(key.into(), value.clone());
            }
        }
        if bridge.api == Api::Responses {
            map.insert("store".into(), json!(false));
            map.insert(
                "max_output_tokens".into(),
                bridge.body["max_output_tokens"].clone(),
            );
        } else {
            map.insert("max_tokens".into(), bridge.body["max_tokens"].clone());
        }
    } else {
        body = bridge.body.clone();
    }
    let mut outbound = bridge.headers.clone();
    if let Some(ua) = headers.get("user-agent") {
        outbound.insert(reqwest::header::USER_AGENT, ua.clone());
    }
    let mut cancel = bridge.cancel.clone();
    if *cancel.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let work = async {
        let response = bridge
            .client
            .post(&bridge.url)
            .headers(outbound)
            .json(&body)
            .timeout(FIRST_BYTE)
            .send()
            .await
            .map_err(|_| Error::Transport)?;
        if !response.status().is_success() {
            let code = response.status().as_u16();
            let headers = response.headers().clone();
            let body = crate::reply::text(response, 64 * 1024)
                .await
                .unwrap_or_default();
            return Err(super::throttle::rejection(code, &headers, &body)
                .map(Error::Limited)
                .unwrap_or(Error::Http(code)));
        }
        if let Some(control) = &bridge.control {
            control.headers(response.headers());
        }
        let mut reply = Reply::default();
        reply.observe_headers(response.headers());
        let value = crate::reply::json(response, 1 << 20)
            .await
            .ok_or(Error::Invalid(
                "Expected a complete JSON provider reply of at most 1 MiB.",
            ))?;
        if !value.is_object() || !value["error"].is_null() {
            return Err(Error::Invalid("Invalid provider envelope."));
        }
        if !bridge.count {
            parse_whole(bridge.api, &value, &mut reply)
                .map_err(|_| Error::Invalid("Provider did not complete the answer."))?;
            if let Some(reason) = reply.problem {
                return Err(Error::Invalid(reason));
            }
        }
        Ok((value, reply))
    };
    let result = tokio::select! { biased; _ = cancel.changed() => Err(Error::Transport), result = work => result };
    let response = match &result {
        Ok((value, reply)) if bridge.execution.harness() && stream => (
            [("content-type", "text/event-stream")],
            client_stream(bridge.api, value, reply),
        )
            .into_response(),
        Ok((value, _)) => Json(value.clone()).into_response(),
        Err(Error::Http(n) | Error::Limited(super::throttle::Rejection { code: n, .. })) => (
            StatusCode::from_u16(*n).unwrap_or(StatusCode::BAD_GATEWAY),
            "Provider rejected the audit request",
        )
            .into_response(),
        Err(_) => (StatusCode::BAD_GATEWAY, "Audit request could not complete").into_response(),
    };
    *bridge.captured.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    response
}

async fn page(State(bridge): State<Arc<Bridge>>, uri: Uri) -> Response {
    if bridge.execution != Execution::Chromium || uri.path() != format!("/{}/page", bridge.key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let key = &bridge.key;
    Html(format!("<!doctype html><meta charset=utf-8><title>Exo audit</title><script>const r=new XMLHttpRequest();r.open('POST','/{key}/request',false);r.setRequestHeader('Content-Type','application/json');r.setRequestHeader('X-Exo-Audit','{key}');r.send('{{}}');document.title=r.status===200?'EXO_AUDIT_COMPLETE':'EXO_AUDIT_FAILED';</script>")).into_response()
}

pub(super) struct Request<'a> {
    pub control: Option<super::throttle::Control>,
    pub execution: Execution,
    pub client: &'a reqwest::Client,
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub api: Api,
    pub body: Value,
    pub prompt: &'a str,
    pub count: bool,
}

pub(super) async fn send(req: Request<'_>) -> Result<(Value, Reply), Error> {
    if req.execution == Execution::Codex && req.api != Api::Responses
        || req.execution == Execution::Claude && req.api != Api::Messages
    {
        return Err(
            "Selected harness requires its native API (Codex: Responses, Claude Code: Messages)"
                .into(),
        );
    }
    let (program, _) = discover(req.execution).await?;
    let home = tempfile::tempdir().map_err(|_| "Cannot create isolated client profile")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "Cannot start audit bridge")?;
    let origin = format!(
        "http://{}",
        listener.local_addr().map_err(|_| "Cannot inspect bridge")?
    );
    let key = uuid::Uuid::new_v4().simple().to_string();
    let mut body = req.body;
    if !req.count {
        body["stream"] = json!(false);
    }
    let (cancel, cancelled) = watch::channel(false);
    let bridge = Arc::new(Bridge {
        client: req.client.clone(),
        url: req.url,
        headers: req.headers,
        body,
        api: req.api,
        execution: req.execution,
        count: req.count,
        key: key.clone(),
        used: AtomicBool::new(false),
        captured: Mutex::new(None),
        cancel: cancelled,
        control: req.control,
    });
    let app = Router::new()
        .fallback(get(page).post(request))
        .layer(DefaultBodyLimit::max(1 << 20))
        .with_state(bridge.clone());
    let _server = Server(
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        }),
        Some(cancel),
    );
    let mut cmd = isolated(&program, home.path());
    let output = home.path().join("answer.txt");
    match req.execution {
        Execution::Chromium => {
            browser_args(&mut cmd, home.path());
            cmd.arg(format!("{origin}/{key}/page"));
        }
        Execution::Curl => {
            cmd.args([
                "--disable",
                "--silent",
                "--show-error",
                "--fail",
                "--max-time",
                "150",
                "--noproxy",
                "*",
                "--request",
                "POST",
                "--header",
                "Content-Type: application/json",
            ])
            .arg("--header")
            .arg(format!("X-Exo-Audit: {key}"))
            .args(["--data", "{}"])
            .arg(format!("{origin}/{key}/request"));
        }
        Execution::Claude => {
            cmd.env("ANTHROPIC_BASE_URL", format!("{origin}/{key}"))
                .env("ANTHROPIC_API_KEY", &key)
                .env("CLAUDE_CODE_MAX_RETRIES", "0")
                .args([
                    "--print",
                    "--bare",
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--mcp-config",
                    "{\"mcpServers\":{}}",
                    "--tools",
                    "",
                    "--output-format",
                    "json",
                    "--model",
                ])
                .arg(bridge.body["model"].as_str().unwrap_or("audit"))
                .args([
                    "--system-prompt",
                    "Answer directly using text only. No tools or external sources.",
                ]);
        }
        Execution::Codex => {
            cmd.env("EXO_AUDIT_KEY", &key)
                .args([
                    "exec",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "--json",
                    "--model",
                ])
                .arg(bridge.body["model"].as_str().unwrap_or("audit"))
                .arg("--output-last-message")
                .arg(&output);
            for setting in ["model_provider=\"exo_audit\"".into(), "model_providers.exo_audit.name=\"Exo audit\"".into(), format!("model_providers.exo_audit.base_url={}", json!(format!("{origin}/{key}/v1"))), "model_providers.exo_audit.wire_api=\"responses\"".into(), "model_providers.exo_audit.env_key=\"EXO_AUDIT_KEY\"".into(), "model_providers.exo_audit.supports_websockets=false".into(), "model_providers.exo_audit.request_max_retries=0".into(), "model_providers.exo_audit.stream_max_retries=0".into(), "approval_policy=\"never\"".into(), "web_search=\"disabled\"".into(), "features.shell_tool=false".into(), "features.unified_exec=false".into(), "features.apply_patch_freeform=false".into(), "features.apps=false".into(), "features.plugins=false".into(), "features.skip_host_skill_discovery=true".into(), "features.multi_agent_v2=false".into(), "shell_environment_policy.inherit=\"none\"".into(), "developer_instructions=\"Answer directly using text only. No tools or external sources.\"".into()] { cmd.arg("-c").arg(setting); }
            cmd.arg("-");
        }
        Execution::Direct => return Err("Direct execution does not use a launcher".into()),
    }
    let completed = if req.execution == Execution::Chromium {
        browser(
            cmd,
            home.path(),
            &format!("{origin}/{key}/page"),
            true,
            FIRST_BYTE + Duration::from_secs(20),
        )
        .await
    } else {
        process(
            cmd,
            if req.execution.harness() {
                req.prompt.as_bytes()
            } else {
                &[]
            },
            FIRST_BYTE + Duration::from_secs(20),
        )
        .await
    };
    let captured = bridge
        .captured
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    // Preserve native status even when the client reports only a generic exit.
    let (value, mut reply) = captured.ok_or_else(|| {
        if completed.is_err() {
            Error::Transport
        } else {
            Error::Invalid("Headless client did not complete an inference through the audit bridge")
        }
    })??;
    let stdout = completed
        .map_err(|_| Error::Invalid("Headless client did not produce a usable final answer"))?;
    match req.execution {
        Execution::Claude => {
            let v: Value = serde_json::from_slice(&stdout)
                .map_err(|_| "Claude Code did not return a JSON result")?;
            reply.text = v["result"]
                .as_str()
                .filter(|s| v["is_error"] != true && !s.is_empty())
                .ok_or("Claude Code did not return a final answer")?
                .to_string();
        }
        Execution::Codex => {
            let metadata = std::fs::symlink_metadata(&output)
                .map_err(|_| "Codex did not produce a final answer")?;
            if !metadata.file_type().is_file() || metadata.len() > 1 << 20 {
                return Err(Error::Invalid("Codex final answer exceeds limits"));
            }
            reply.text = std::fs::read_to_string(output).map_err(|_| "Cannot read Codex answer")?;
        }
        _ => (),
    }
    Ok((value, reply))
}
