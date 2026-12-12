//! Cancellable export execution. The UI owns ordering; each job owns its process.
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
};
use tauri::{AppHandle, Emitter};
static JOBS: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = LazyLock::new(Default::default);
#[derive(Clone)]
pub struct Control {
    pub id: String,
    pub cancelled: Arc<AtomicBool>,
}
impl Control {
    pub fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err("Export cancelled".into())
        } else {
            Ok(())
        }
    }
    pub fn progress(&self, app: &AppHandle, pct: f64) {
        let _ = app.emit(
            "export-job-progress",
            serde_json::json!({"id":self.id,"pct":pct}),
        );
    }
}
struct Registration(String);
impl Drop for Registration {
    fn drop(&mut self) {
        JOBS.lock().unwrap().remove(&self.0);
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    id: String,
    kind: String,
    input: Option<String>,
    inputs: Option<Vec<crate::clips::MontageSeg>>,
    #[serde(default)]
    start: f64,
    #[serde(default)]
    end: f64,
    target_mb: Option<f64>,
    audio_tracks: Option<Vec<(u32, f32)>>,
    output_dir: String,
}
#[tauri::command]
pub fn cancel_export_job(id: String) -> Result<(), String> {
    if id.len() > 128 {
        return Err("Invalid job ID".into());
    }
    let mut jobs = JOBS.lock().unwrap();
    if jobs.len() >= 1024 && !jobs.contains_key(&id) {
        return Err("Too many export jobs".into());
    }
    jobs.entry(id).or_default().store(true, Ordering::Relaxed);
    Ok(())
}
#[tauri::command]
pub async fn render_export_job(app: AppHandle, request: Request) -> Result<String, String> {
    if request.id.is_empty()
        || request.id.len() > 128
        || !request.start.is_finite()
        || !request.end.is_finite()
        || request.start < 0.0
    {
        return Err("Invalid export request".into());
    }
    if !std::path::Path::new(&request.output_dir).is_dir() {
        return Err("Export folder is unavailable. Choose another destination and retry.".into());
    }
    let control = {
        let mut jobs = JOBS.lock().unwrap();
        let flag = jobs.entry(request.id.clone()).or_default().clone();
        Control {
            id: request.id.clone(),
            cancelled: flag,
        }
    };
    let _registration = Registration(request.id);
    control.check()?;
    if request.kind == "montage" {
        let inputs = request.inputs.ok_or("No montage inputs")?;
        return crate::clips::export_montage_job(
            app,
            inputs,
            Some(request.output_dir),
            Some(control),
        )
        .await;
    }
    if request.kind != "discord" {
        return Err("Unknown export type".into());
    }
    let input = request.input.ok_or("No source clip")?;
    let target = request.target_mb.unwrap_or(10.0);
    if !target.is_finite() || !(1.0..=2000.0).contains(&target) {
        return Err("Invalid export size limit".into());
    }
    let stem = PathBuf::from(&input)
        .file_stem()
        .ok_or("Invalid source")?
        .to_string_lossy()
        .to_string();
    let output = crate::clips::reserve_output(
        PathBuf::from(&request.output_dir).join(format!("{stem}_discord.mp4")),
    )?;
    let processing = crate::processing::begin(&output, "Exporting");
    let result = crate::clips::encode_selection_job(
        &app,
        &input,
        request.start,
        request.end,
        request.audio_tracks,
        target,
        None,
        output.clone(),
        "export",
        Some(control),
        None,
    )
    .await;
    drop(processing);
    if result.is_err() {
        let _ = std::fs::remove_file(&output);
    }
    result
}

pub fn cancel_all() {
    for flag in JOBS.lock().unwrap().values() {
        flag.store(true, Ordering::Relaxed);
    }
}
