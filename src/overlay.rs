//! Exa on top of other windows.
//!
//! The overlay is a second, short-lived run of the desktop window program
//! (`exo-switch-ui --overlay=<notice id>`). It shows the notice and exits, so
//! nothing stays in memory between notices and it works with the dashboard
//! closed.

use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

static CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// Newest notice the overlay has put on screen.
static SHOWN: AtomicI64 = AtomicI64::new(0);

pub fn window_exe() -> Option<PathBuf> {
    let name = format!("exo-switch-ui{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().ok()?;
    let beside = exe.with_file_name(&name);
    if beside.exists() {
        return Some(beside);
    }
    // Started from the source folder: target/<profile>/ here, src-tauri/target/<profile>/ there.
    let (profile, target) = (exe.parent()?, exe.parent()?.parent()?);
    let built = target
        .parent()?
        .join("src-tauri/target")
        .join(profile.file_name()?)
        .join(name);
    (target.file_name()? == "target" && built.exists()).then_some(built)
}

/// Not over a full-screen game, video or presentation (and requires a display on Linux).
pub fn can_show() -> bool {
    #[cfg(target_os = "linux")]
    if !std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        && !std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    {
        return false;
    }
    window_exe().is_some() && !full_screen_app()
}

#[cfg(windows)]
fn full_screen_app() -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn SHQueryUserNotificationState(state: *mut i32) -> i32;
    }
    let mut state = 0;
    // 2 full-screen app, 3 full-screen Direct3D, 4 presentation mode
    unsafe { SHQueryUserNotificationState(&mut state) == 0 && (2..=4).contains(&state) }
}

#[cfg(not(windows))]
fn full_screen_app() -> bool {
    false
}

pub fn dismiss() {
    if let Ok(mut c) = CHILD.lock() {
        if let Some(mut child) = c.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Ensures at most one overlay process is active at any time (atomic check + spawn).
fn ensure_running(id: i64) -> bool {
    if crate::config::sandboxed() {
        return false;
    }
    let Ok(mut slot) = CHILD.lock() else {
        return false;
    };
    if let Some(child) = slot.as_mut() {
        match child.try_wait() {
            Ok(None) => return true,
            _ => {
                *slot = None;
            }
        }
    }
    let Some(exe) = window_exe() else {
        return false;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(format!("--overlay={id}"));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0);
    }
    match cmd.spawn() {
        Ok(c) => {
            *slot = Some(c);
            true
        }
        Err(_) => false,
    }
}

/// The overlay reports each notice it puts on screen.
pub fn mark_shown(id: i64) {
    SHOWN.fetch_max(id, Ordering::Relaxed);
}

/// Shows the notice, or calls `instead` when the overlay cannot. An overlay
/// that is already up picks the notice up from the event stream; if it was just
/// closing and missed it, a new one is started.
pub fn show(
    id: i64,
    state: std::sync::Arc<crate::proxy::AppState>,
    instead: impl FnOnce() + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut tries = 0;
        loop {
            if state.config_snapshot().mascot_hidden() {
                return;
            }
            if SHOWN.load(Ordering::Relaxed) >= id {
                return;
            }
            tries += 1;
            if tries > 3 || !ensure_running(id) {
                return instead();
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}
