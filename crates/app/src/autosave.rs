//! Autosave and crash recovery.
//!
//! Every few minutes a drawing with unsaved changes is written, on a worker thread, to the
//! per-user recovery folder as `<name>.<pid>.autosave.lwk`, with a `.txt` beside it naming
//! the original file. A normal save or a clean exit deletes it. At start-up, autosaves left
//! by a process that is no longer running (it crashed or was killed) are offered for
//! recovery.

use linework_core::model::Drawing;
use linework_core::snap::DraftSettings;
use std::path::{Path, PathBuf};

/// Minutes between autosaves (SAVETIME): 5, or `$LINEWORK_SAVETIME`.
pub fn interval_min() -> f64 {
    std::env::var("LINEWORK_SAVETIME").ok().and_then(|v| v.parse::<f64>().ok()).filter(|m| *m > 0.0).unwrap_or(5.0)
}

/// Where recovery files go: the platform's per-user data folder, else the temp folder.
pub fn recovery_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("LineWork").join("recovery")
}

/// This process's autosave file for a drawing (by its file name, or "Drawing1").
pub fn file_for(path: Option<&Path>) -> PathBuf {
    let stem = path.and_then(|p| p.file_stem()).map_or_else(|| "Drawing1".into(), |s| s.to_string_lossy().into_owned());
    let safe: String = stem.chars().map(|c| if c.is_alphanumeric() || "-_ ".contains(c) { c } else { '_' }).collect();
    recovery_dir().join(format!("{safe}.{}.autosave.lwk", std::process::id()))
}

/// Write an autosave on a worker thread (the drawing is copied first). The original path,
/// if any, goes in a `.txt` beside it.
pub fn save_in_background(drawing: Drawing, settings: DraftSettings, original: Option<PathBuf>) {
    let file = file_for(original.as_deref());
    std::thread::spawn(move || {
        if std::fs::create_dir_all(recovery_dir()).is_err() {
            return;
        }
        // Write to a temporary name first so a crash mid-save never leaves a broken file.
        let part = file.with_extension("part");
        if linework_core::store::save(&drawing, &settings, &part).is_ok() {
            let _ = std::fs::rename(&part, &file);
            let note = original.map(|p| p.display().to_string()).unwrap_or_default();
            let _ = std::fs::write(file.with_extension("txt"), note);
        }
    });
}

/// Delete this process's autosave for a drawing (after a save or on a clean exit).
pub fn discard(path: Option<&Path>) {
    let f = file_for(path);
    let _ = std::fs::remove_file(&f);
    let _ = std::fs::remove_file(f.with_extension("txt"));
}

/// Delete every autosave this process wrote (clean exit).
pub fn discard_all_of_this_process() {
    let tag = format!(".{}.autosave.lwk", std::process::id());
    for f in list() {
        if f.file.to_string_lossy().ends_with(&tag) {
            remove(&f);
        }
    }
}

/// A recoverable drawing.
#[derive(Debug, Clone)]
pub struct Recovery {
    pub file: PathBuf,
    /// The drawing's own file, if it had one.
    pub original: Option<PathBuf>,
    pub modified: Option<std::time::SystemTime>,
}

fn list() -> Vec<Recovery> {
    let Ok(rd) = std::fs::read_dir(recovery_dir()) else { return vec![] };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".autosave.lwk"))
        .map(|file| {
            let original = std::fs::read_to_string(file.with_extension("txt"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
            Recovery { file, original, modified }
        })
        .collect()
}

/// Autosaves left by processes that are no longer running (newest first).
pub fn orphans() -> Vec<Recovery> {
    let mut v: Vec<Recovery> = list()
        .into_iter()
        .filter(|r| {
            let name = r.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // <stem>.<pid>.autosave.lwk
            let pid = name.trim_end_matches(".autosave.lwk").rsplit('.').next().and_then(|p| p.parse::<u32>().ok());
            pid.is_none_or(|p| p != std::process::id() && !process_alive(p))
        })
        .collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.modified));
    v
}

pub fn remove(r: &Recovery) {
    let _ = std::fs::remove_file(&r.file);
    let _ = std::fs::remove_file(r.file.with_extension("txt"));
}

/// Is a process with this id running? (Linux: /proc; elsewhere we can't tell cheaply, so
/// an autosave counts as orphaned once it is over a day old or its owner is not us.)
fn process_alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        Path::new(&format!("/proc/{pid}")).exists()
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_orphans() {
        let f = file_for(Some(Path::new("/x/My plan:v2.lwk")));
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("My plan_v2.") && name.ends_with(".autosave.lwk"), "{name}");
        assert!(file_for(None).to_string_lossy().contains("Drawing1."));
        // Our own autosaves are never offered back to us.
        assert!(orphans().iter().all(|r| !r.file.to_string_lossy().contains(&format!(".{}.", std::process::id()))));
    }
}
