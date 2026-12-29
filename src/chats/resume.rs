//! Continues an old chat in the app it came from.

use std::path::{Path, PathBuf};

/// The program and its arguments. `None` when the app can't open an old chat, or
/// when the ID has anything in it that a terminal could misread.
pub fn command(app: &str, id: &str) -> Option<Vec<String>> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if id.is_empty() || id.starts_with(['-', '.']) || !id.chars().all(plain) {
        return None;
    }
    let (program, option) = match app {
        "codex" => ("codex", "resume"),
        "claude" => ("claude", "--resume"),
        "gemini" => ("gemini", "--resume"),
        "opencode" => ("opencode", "-s"),
        "pi" => ("pi", "--session"),
        "omp" => ("omp", "--resume"),
        "kimi" => ("kimi", "--session"),
        "grok" => ("grok", "--resume"),
        "mcode" => ("mcode", "--session"),
        _ => return None,
    };
    Some([program, option, id].map(str::to_string).to_vec())
}

/// Finds a program the way a terminal would, except in the current folder.
pub fn on_path(program: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            endings
                .iter()
                .map(move |end| dir.join(format!("{program}{end}")))
        })
        .find(|file| file.is_file())
}

/// Everything that has to be true before a terminal is opened.
pub fn check(app: &str, id: &str, folder: Option<&str>) -> Result<(Vec<String>, PathBuf), String> {
    let name = super::app_name(app);
    let words =
        command(app, id).ok_or_else(|| format!("{name} can't open an old chat from outside."))?;
    let folder = PathBuf::from(folder.unwrap_or_default());
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(format!(
            "This chat's folder isn't there any more: {}. Copy the command to continue it somewhere else.",
            folder.display()
        ));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    if on_path(&words[0], &path).is_none() {
        return Err(format!(
            "{name} isn't installed as a terminal command: \"{}\" wasn't found.",
            words[0]
        ));
    }
    Ok((words, folder))
}

#[cfg(windows)]
pub fn open_terminal(words: &[String], folder: &Path) -> Result<(), String> {
    if crate::config::sandboxed() {
        return Err("The demo doesn't open terminals.".to_string());
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new("cmd.exe")
        .args(["/D", "/K"])
        .args(words)
        .current_dir(folder)
        // Otherwise a file called codex.cmd in the project would run instead.
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Exo couldn't open a terminal: {e}."))
}

#[cfg(not(windows))]
pub fn open_terminal(_words: &[String], _folder: &Path) -> Result<(), String> {
    Err("Exo can only open a terminal on Windows. Copy the command instead.".to_string())
}
