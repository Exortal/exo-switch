#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Exo Switch desktop window.
//!
//! This is only a window. The proxy, the API, the dashboard page and the tray
//! icon all live in the backend (`exo-switch.exe`), which runs as a separate
//! process so that closing the window never interrupts proxy traffic.
//!
//! - Backend already running: show its dashboard.
//! - Backend not running: start it with `--headless`, then show the dashboard.
//! - Backend goes away: show a local page until it is back.
//!
//! With `--overlay=<notice id>` it is Exa instead: a small see-through window
//! above everything else that shows the notice and exits.

#[path = "../../src/endpoint.rs"]
mod endpoint;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tauri::ipc::CapabilityBuilder;
use tauri::webview::{Color, NewWindowResponse};
#[cfg(not(target_os = "linux"))]
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const WINDOW: &str = "main";
const OVERLAY: &str = "exa";
const WALL: &str = "wall";
/// Room for Exa and her message, in logical pixels.
const OVERLAY_SIZE: (f64, f64) = (488.0, 236.0);
const POLL: Duration = Duration::from_millis(500);
/// While starting, look more often so the dashboard shows the moment it is up.
const POLL_STARTING: Duration = Duration::from_millis(40);
/// Consecutive failed health checks before the backend counts as gone.
const DOWN_AFTER: u32 = 4;
const START_GRACE: Duration = Duration::from_secs(20);
const UPDATE_GRACE: Duration = Duration::from_secs(45);

// ---------------------------------------------------------------------------
// Backend process
// ---------------------------------------------------------------------------

fn backend_addr() -> SocketAddr {
    let preferred = endpoint::preferred();
    endpoint::client_addr(endpoint::remembered(preferred).unwrap_or(preferred))
}

fn dashboard_url() -> Url {
    Url::parse(&format!("http://{}/_ui", backend_addr())).expect("socket address URL")
}

fn paired_dashboard_url() -> Url {
    let mut url = dashboard_url();
    let preferred = endpoint::preferred();
    if preferred.ip().is_loopback() {
        if let Ok(launcher) =
            std::fs::read_to_string(endpoint::record_path(preferred).with_extension("html"))
        {
            let prefix = format!("{}#exo=", url.as_str());
            if let Some((_, tail)) = launcher.split_once(&prefix) {
                let code = tail.split('"').next().unwrap_or("");
                if code.len() == 64 && code.bytes().all(|c| c.is_ascii_hexdigit()) {
                    url.set_fragment(Some(&format!("exo={code}")));
                }
            }
        }
    }
    url
}

fn backend_healthy() -> bool {
    endpoint::healthy(backend_addr())
}

/// The backend sits next to this executable.
fn backend_exe() -> Option<PathBuf> {
    let name = format!("exo-switch{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().ok()?;
    let beside = exe.with_file_name(&name);
    // Started from the source folder: src-tauri/target/<profile>/ here, target/<profile>/ there.
    let built = || {
        let (profile, tauri) = (exe.parent()?, exe.parent()?.parent()?.parent()?);
        let built = tauri
            .parent()?
            .join("target")
            .join(profile.file_name()?)
            .join(&name);
        (tauri.file_name()? == "src-tauri" && built.exists()).then_some(built)
    };
    if beside.exists() {
        Some(beside)
    } else {
        built().or(Some(beside))
    }
}

/// Never close a shell for another install or a backend-only swap. Only the
/// normal window requests reopening; overlays are short lived.
fn yield_to_bundle(marker: &std::path::Path, reopen: bool) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(marker) else {
        return false;
    };
    if !meta.is_file()
        || meta.len() != endpoint::REPLACE_UI.len() as u64
        || !meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(120))
        || std::fs::read(marker).ok().as_deref() != Some(endpoint::REPLACE_UI)
    {
        return false;
    }
    !reopen
        || std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(marker.with_extension("updating.reopen"))
            .is_ok()
}

fn replacing_shell(reopen: bool) -> bool {
    backend_exe()
        .is_some_and(|exe| yield_to_bundle(&exe.with_file_name("exo-switch.updating"), reopen))
}

/// The backend's updater writes `exo-switch.updating` (or legacy `.new`) before restarting.
fn update_in_progress() -> bool {
    let Some(exe) = backend_exe() else {
        return false;
    };
    let markers = [
        exe.parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("exo-switch.updating"),
        PathBuf::from(format!("{}.new", exe.display())),
    ];
    markers.iter().any(|p| {
        std::fs::metadata(p)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(120))
    })
}

fn spawn_backend() -> Result<(), String> {
    let exe = backend_exe().ok_or("Could not work out where Exo Switch is installed.")?;
    if !exe.exists() {
        return Err(format!("{} is missing.", exe.display()));
    }
    let mut cmd = Command::new(&exe);
    cmd.arg("--headless")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start {}: {e}", exe.display()))
}

/// "Start" button on the local page. The watcher opens the dashboard once the
/// backend answers.
#[tauri::command(async)]
fn start_backend() -> Result<(), String> {
    if backend_healthy() {
        return Ok(());
    }
    spawn_backend()?;
    let began = Instant::now();
    while began.elapsed() < START_GRACE {
        if backend_healthy() {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
    Err("The backend started but is not answering.".into())
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

/// Window material behind a see-through dashboard; anything else is plain glass.
#[tauri::command]
#[cfg_attr(target_os = "linux", allow(unused_variables))]
fn set_glass(window: WebviewWindow, material: String) -> Result<(), String> {
    // Composited Linux desktops already support plain alpha transparency via
    // `.transparent(true)`; Tauri's `set_effects` (Mica/Acrylic) is unsupported on Linux.
    #[cfg(target_os = "linux")]
    {
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let effect = match material.as_str() {
            "mica" => Some(Effect::MicaDark),
            "acrylic" => Some(Effect::Acrylic),
            _ => None,
        };
        // Applying one material does not remove the last one, so clear first.
        window.set_effects(None).map_err(|e| e.to_string())?;
        if let Some(e) = effect {
            let config = EffectsBuilder::new()
                .effect(e)
                .color(Color(10, 10, 10, 60))
                .build();
            window.set_effects(config).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Lets the dashboard, and only that address, use the window buttons.
fn allow_dashboard(app: &AppHandle) -> tauri::Result<()> {
    let addr = backend_addr();
    let origin = format!("http://{addr}");
    app.add_capability(
        CapabilityBuilder::new(format!("dashboard-{}", addr.port()))
            .local(false)
            .remote(format!("{origin}/*"))
            .window(WINDOW)
            .permission("allow-set-glass")
            .permission("core:window:allow-minimize")
            .permission("core:window:allow-toggle-maximize")
            .permission("core:window:allow-internal-toggle-maximize")
            .permission("core:window:allow-is-maximized")
            .permission("core:window:allow-close")
            .permission("core:window:allow-start-dragging"),
    )
}

/// Local page bundled in this binary; the fragment picks the message.
fn local_page(view: &str) -> Url {
    let origin = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    Url::parse(&format!("{origin}/index.html#{view}")).unwrap()
}

fn is_ours(url: &Url) -> bool {
    let same = |o: &Url| {
        url.scheme() == o.scheme()
            && url.host_str() == o.host_str()
            && url.port_or_known_default() == o.port_or_known_default()
    };
    same(&dashboard_url()) || same(&local_page("")) || matches!(url.scheme(), "about" | "blob")
}

fn open_in_browser(url: &Url) {
    if matches!(url.scheme(), "http" | "https") {
        let _ = open::that_detached(url.as_str());
    }
}

fn focus(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn create_window(app: &AppHandle, healthy: bool, failed: bool) -> tauri::Result<WebviewWindow> {
    let url = if healthy {
        WebviewUrl::External(paired_dashboard_url())
    } else if failed {
        WebviewUrl::App("index.html#stopped".into())
    } else {
        WebviewUrl::App("index.html".into())
    };
    let opener = app.clone();
    WebviewWindowBuilder::new(app, WINDOW, url)
        .title("Exo Switch")
        .inner_size(1280.0, 780.0)
        .min_inner_size(720.0, 480.0)
        .center()
        .zoom_hotkeys_enabled(true)
        .theme(Some(tauri::Theme::Dark))
        // The page draws its own title bar; edges still resize and snap.
        .decorations(false)
        .shadow(true)
        // See-through only where the page is; it paints a solid background
        // unless transparency is turned on in Appearance.
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        // Tauri's own drop handler would swallow file drops onto the page.
        .disable_drag_drop_handler()
        .on_navigation(|url| {
            let ours = is_ours(url);
            if !ours {
                open_in_browser(url);
            }
            ours
        })
        .on_new_window(move |url, _| {
            if is_wall(&url) {
                let app = opener.clone();
                // A window cannot be made inside this callback on Windows.
                std::thread::spawn(move || open_wall(&app, url));
            } else {
                open_in_browser(&url);
            }
            NewWindowResponse::Deny
        })
        .build()
}

/// The pelican wall is a website, opened live in a window of its own. `wall.js`
/// hides everything around the results. It gets no access to Exo.
fn is_wall(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("mozhenzhen.com")
        && url.path().starts_with("/pelican")
}

fn open_wall(app: &AppHandle, url: Url) {
    if let Some(w) = app.get_webview_window(WALL) {
        let _ = w.navigate(url);
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, WALL, WebviewUrl::External(url.clone()))
        .title("Pelican wall, from mozhenzhen.com")
        .theme(Some(tauri::Theme::Dark))
        .background_color(Color(10, 10, 10, 255))
        .initialization_script(include_str!("../shell/wall.js"))
        .inner_size(1180.0, 820.0)
        .min_inner_size(480.0, 480.0)
        .center()
        .on_navigation(|url| matches!(url.scheme(), "https" | "about" | "blob"))
        .on_new_window(|url, _| {
            open_in_browser(&url);
            NewWindowResponse::Deny
        })
        .build();
    if built.is_err() {
        open_in_browser(&url);
    }
}

/// Follows the backend for the life of the window.
fn watch(window: WebviewWindow, mut live: bool, mut start_error: bool) {
    let mut granted = std::collections::HashSet::new();
    if live {
        granted.insert(backend_addr());
    }
    let mut misses = 0u32;
    let mut last_version = if live {
        endpoint::health_version(backend_addr())
    } else {
        None
    };
    let mut waiting_until = Instant::now() + START_GRACE;
    let mut view = "starting";
    let show = |v: &str| {
        let _ = window.navigate(local_page(v));
    };
    if start_error {
        view = "stopped";
        show(view);
    }
    loop {
        let starting = !live && view != "stopped" && Instant::now() < waiting_until;
        std::thread::sleep(if starting { POLL_STARTING } else { POLL });
        let addr = backend_addr();
        if let Some(ver) = endpoint::health_version(addr) {
            misses = 0;
            start_error = false;
            let version_changed = last_version
                .as_deref()
                .is_some_and(|prev| !prev.is_empty() && !ver.is_empty() && prev != ver);
            if !live
                || version_changed
                || window
                    .url()
                    .is_ok_and(|url| url.origin() != dashboard_url().origin())
            {
                if !granted.contains(&addr) {
                    if allow_dashboard(window.app_handle()).is_err() {
                        continue;
                    }
                    granted.insert(addr);
                }
                live = window.navigate(paired_dashboard_url()).is_ok();
                if live {
                    last_version = Some(ver);
                }
            } else if last_version.is_none() && !ver.is_empty() {
                last_version = Some(ver);
            }
            continue;
        }
        if replacing_shell(true) {
            window.app_handle().exit(0);
            return;
        }
        misses += 1;
        if live {
            let updating = update_in_progress();
            if !updating && misses < DOWN_AFTER {
                continue;
            }
            live = false;
            view = if updating { "updating" } else { "stopped" };
            waiting_until = Instant::now() + UPDATE_GRACE;
            show(view);
        } else if view != "stopped" && !start_error && Instant::now() > waiting_until {
            view = "stopped";
            show(view);
        }
    }
}

/// Lower right corner of the main screen, clear of the taskbar.
fn overlay_position(app: &AppHandle) -> (f64, f64) {
    let monitor = app.primary_monitor().ok().flatten().or_else(|| {
        app.available_monitors()
            .ok()
            .and_then(|mut m| m.drain(..).next())
    });
    let Some(screen) = monitor else {
        return (0.0, 0.0);
    };
    let (scale, area) = (screen.scale_factor(), screen.work_area());
    let origin_x = f64::from(area.position.x) / scale;
    let origin_y = f64::from(area.position.y) / scale;
    let right = f64::from(area.position.x) + f64::from(area.size.width);
    let bottom = f64::from(area.position.y) + f64::from(area.size.height);
    (
        (right / scale - OVERLAY_SIZE.0).max(origin_x),
        (bottom / scale - OVERLAY_SIZE.1).max(origin_y),
    )
}

/// The page closes the window when it is done, which ends the process. It must
/// never outlive that: an empty window on top would still catch clicks.
fn run_overlay(notice: i64) {
    std::thread::spawn(|| {
        let began = Instant::now();
        let mut misses = 0;
        while misses < 3 && began.elapsed() < Duration::from_secs(150) {
            std::thread::sleep(Duration::from_secs(1));
            misses = if backend_healthy() { 0 } else { misses + 1 };
            if misses > 0 && replacing_shell(false) {
                std::process::exit(0);
            }
        }
        std::process::exit(1);
    });
    let built = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![start_backend, set_glass])
        .setup(move |app| {
            let mut url = paired_dashboard_url();
            let origin = url.origin().ascii_serialization();
            app.add_capability(
                CapabilityBuilder::new("overlay")
                    .local(false)
                    .remote(format!("{origin}/*"))
                    .window(OVERLAY)
                    .permission("core:window:allow-close"),
            )?;
            url.set_path("/_ui/exa");
            url.set_query(Some(&format!("from={notice}")));
            let (x, y) = overlay_position(app.handle());
            let mut window = WebviewWindowBuilder::new(app, OVERLAY, WebviewUrl::External(url))
                .title("Exa")
                .inner_size(OVERLAY_SIZE.0, OVERLAY_SIZE.1)
                .position(x, y)
                .decorations(false)
                .shadow(false)
                .transparent(true)
                .background_color(Color(0, 0, 0, 0))
                .resizable(false)
                .always_on_top(true)
                .skip_taskbar(true)
                // Never take the keyboard away from what the user is typing in.
                .focused(false)
                .focusable(false)
                .on_navigation(is_ours);
            // Its own profile, so it never waits for the main window's.
            if let Ok(dir) = app.path().app_local_data_dir() {
                window = window.data_directory(dir.join("exa"));
            }
            window.build()?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|_, _| {}),
        Err(e) => {
            eprintln!("exo-switch-ui overlay: {e}");
            std::process::exit(1);
        }
    }
}

fn main() {
    let notice = std::env::args().find_map(|a| a.strip_prefix("--overlay=")?.parse().ok());
    if let Some(id) = notice {
        return run_overlay(id);
    }
    let built = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| focus(app)))
        .invoke_handler(tauri::generate_handler![start_backend, set_glass])
        .setup(|app| {
            let healthy = backend_healthy();
            // Start the backend first: it is usually ready before the webview is.
            let failed = !healthy && !update_in_progress() && spawn_backend().is_err();
            if healthy {
                allow_dashboard(app.handle())?;
            }
            let window = create_window(app.handle(), healthy, failed)?;
            std::thread::spawn(move || watch(window, healthy, failed));
            Ok(())
        })
        .build(tauri::generate_context!());

    match built {
        // Closing the window ends this process only; the backend keeps running.
        // The pelican wall goes with it.
        Ok(app) => app.run(|app, event| {
            if let tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } = event
            {
                if label == WINDOW {
                    app.exit(0);
                }
            }
        }),
        // No usable webview: the dashboard still works in a normal browser.
        Err(e) => {
            eprintln!("exo-switch-ui: {e}");
            if backend_healthy() || (!update_in_progress() && start_backend().is_ok()) {
                if let Some(url) = endpoint::launcher_url() {
                    let _ = open::that_detached(url);
                }
            }
        }
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn only_fresh_adjacent_bundles_ask_the_window_to_exit_and_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "exo-shell-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("exo-switch.updating");
        let ack = marker.with_extension("updating.reopen");
        assert!(!yield_to_bundle(&marker, true));
        std::fs::write(&marker, b"backend").unwrap();
        assert!(!yield_to_bundle(&marker, true));
        std::fs::write(&marker, endpoint::REPLACE_UI).unwrap();
        assert!(yield_to_bundle(&marker, false));
        assert!(!ack.exists());
        assert!(yield_to_bundle(&marker, true));
        assert!(ack.exists());
        std::fs::remove_file(ack).unwrap();
        let stale = std::time::SystemTime::now() - Duration::from_secs(180);
        std::fs::File::options()
            .write(true)
            .open(&marker)
            .unwrap()
            .set_modified(stale)
            .unwrap();
        assert!(!yield_to_bundle(&marker, true));
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
