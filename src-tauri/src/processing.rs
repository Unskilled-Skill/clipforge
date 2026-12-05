//! Files the app is still writing in the clips folder (a finished match
//! being remuxed, highlights being cut, a clip being trimmed, a preview
//! conversion, an export). The library lists them as soon as they exist,
//! so it greys them out and refuses to open them until their job ends:
//! a half-written MP4 looks like a broken clip.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Job {
    pub id: u64,
    /// Forward-slash path, as `list_clips` reports it.
    pub path: String,
    /// What the app is doing to it, shown to the user ("Finishing full match").
    pub label: String,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);
static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

fn changed() {
    if let Some(app) = APP.get() {
        let _ = app.emit("processing-changed", jobs());
    }
}

pub fn jobs() -> Vec<Job> {
    JOBS.lock().unwrap().clone()
}

pub fn is_processing(path: &str) -> bool {
    let path = path.replace('\\', "/");
    JOBS.lock().unwrap().iter().any(|j| j.path.eq_ignore_ascii_case(&path))
}

/// Marks `path` as being processed until the returned guard drops.
#[must_use = "the file counts as processing only while the guard lives"]
pub fn begin(path: impl AsRef<std::path::Path>, label: &str) -> Guard {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = path.as_ref().to_string_lossy().replace('\\', "/");
    JOBS.lock().unwrap().push(Job { id, path, label: label.to_string() });
    changed();
    Guard(id)
}

pub struct Guard(u64);

impl Drop for Guard {
    fn drop(&mut self) {
        JOBS.lock().unwrap().retain(|j| j.id != self.0);
        changed();
    }
}

#[tauri::command]
pub fn processing_jobs() -> Vec<Job> {
    jobs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_lists_path_until_dropped() {
        let guard = begin(r"C:\Clips\Hunger Session 1.mp4", "Finishing full match");
        let listed = jobs();
        assert!(listed.iter().any(|j| j.path == "C:/Clips/Hunger Session 1.mp4" && j.label == "Finishing full match"));
        assert!(is_processing(r"c:\clips\hunger session 1.mp4"));
        drop(guard);
        assert!(!is_processing("C:/Clips/Hunger Session 1.mp4"));
        assert!(!jobs().iter().any(|j| j.path == "C:/Clips/Hunger Session 1.mp4"));
    }
}
