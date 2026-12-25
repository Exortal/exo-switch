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
    Some(std::env::current_exe().ok()?.with_file_name(name)).filter(|p| p.exists())
}

/// Not over a full-screen game, video or presentation (and requires a display on Linux).
pub fn can_show() -> bool {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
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

fn running() -> bool {
    CHILD
        .lock()
        .map(|mut c| c.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))))
        .unwrap_or(false)
}

fn start(id: i64) -> bool {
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
    let child = cmd.spawn();
    match (child, CHILD.lock()) {
        (Ok(c), Ok(mut slot)) => {
            *slot = Some(c);
            true
        }
        _ => false,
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
            if !running() {
                tries += 1;
                if tries > 2 || !start(id) {
                    return instead();
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}
