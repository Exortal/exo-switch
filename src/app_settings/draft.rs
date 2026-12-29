//! One change to files of several apps at once. Everything is worked out first and
//! only then written, so it happens completely or not at all, and is one step to undo.

use super::merge::Format;
use super::{history, label, one_at_a_time, put_back, record, reload, write_all, Edit, Place};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Draft {
    edits: Vec<Edit>,
}

impl Draft {
    fn index(&mut self, at: &Path, format: Format) -> Result<usize, String> {
        // Write to the file a link points at, so the link stays.
        let is_link = fs::symlink_metadata(at).is_ok_and(|m| m.file_type().is_symlink());
        let real = is_link.then(|| fs::canonicalize(at).ok()).flatten();
        let place = Place {
            at: real.unwrap_or_else(|| at.to_path_buf()),
            format,
        };
        if let Some(i) = self.edits.iter().position(|e| e.place.at == place.at) {
            return Ok(i);
        }
        let text = place.read()?;
        self.edits.push(Edit {
            place,
            before: text.clone(),
            after: text,
        });
        Ok(self.edits.len() - 1)
    }

    /// The file as it will be, with what this draft already changed in it.
    pub fn read(&mut self, at: &Path, format: Format) -> Result<Option<String>, String> {
        let i = self.index(at, format)?;
        Ok(self.edits[i].after.clone())
    }

    /// `None` deletes the file. Windows line ends are kept.
    pub fn set(&mut self, at: &Path, format: Format, text: Option<String>) -> Result<(), String> {
        let i = self.index(at, format)?;
        let edit = &mut self.edits[i];
        let windows = edit.before.as_ref().is_some_and(|b| b.contains("\r\n"));
        edit.after = text.map(|t| {
            if windows {
                t.replace("\r\n", "\n").replace('\n', "\r\n")
            } else {
                t
            }
        });
        Ok(())
    }
}

/// What to tell the user when `at` can't be changed safely.
pub fn problem(at: &Path, why: &str) -> String {
    Place {
        at: PathBuf::from(at),
        format: Format::Text,
    }
    .problem(why)
}

/// Works out a change with `plan`, writes it and remembers it under `scope` for undo.
pub fn change(
    scope: &str,
    plan: impl FnOnce(&mut Draft) -> Result<String, String>,
) -> Result<String, String> {
    label(scope)?;
    let _guard = one_at_a_time();
    // Fail now rather than after the change if its undo steps are unreadable.
    history(scope)?;
    let mut draft = Draft::default();
    let message = plan(&mut draft)?;
    let mut edits = draft.edits;
    edits.retain(|e| e.before != e.after);
    if edits.is_empty() {
        return Ok(message);
    }
    let result = write_all(&edits)
        .and_then(|()| record(scope, &message, edits.clone()).map_err(|e| put_back(&edits, e)));
    reload();
    result.map(|()| message)
}

/// Looks at files without changing them, and never while a change is being written.
pub fn look<T>(read: impl FnOnce(&mut Draft) -> T) -> T {
    let _guard = one_at_a_time();
    read(&mut Draft::default())
}
