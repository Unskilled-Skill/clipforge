//! Bounded local recording history; no telemetry or uploads.
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
static GATE: Mutex<()> = Mutex::new(());
const LIMIT: usize = 200;
#[derive(Clone, Serialize, Deserialize)]
pub struct Event {
    pub at: u64,
    pub kind: String,
    pub game: Option<String>,
    pub message: String,
    pub render_lag_pct: f64,
    pub encoder_lag_pct: f64,
}
fn path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("capture-history.json"))
}
fn load(path: &std::path::Path) -> Vec<Event> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn persist(path: &std::path::Path, event: Event) -> Result<(), String> {
    let mut events = load(path);
    events.push(event);
    if events.len() > LIMIT {
        events.drain(..events.len() - LIMIT);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_vec(&events).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}
fn record_inner(
    app: &AppHandle,
    kind: &str,
    game: Option<&str>,
    message: &str,
) -> Result<(), String> {
    let _guard = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let path = path(app)?;
    let h = crate::health::latest();
    let event = Event {
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        kind: kind.into(),
        game: game.map(str::to_string),
        message: message.into(),
        render_lag_pct: h.render_lag_pct,
        encoder_lag_pct: h.encoder_lag_pct,
    };
    persist(&path, event.clone())?;
    let _ = app.emit("capture-history-changed", event);
    Ok(())
}
pub fn record(app: &AppHandle, kind: &str, game: Option<&str>, message: &str) {
    if let Err(e) = record_inner(app, kind, game, message) {
        crate::logs::line(&format!("could not save capture history: {e}"));
    }
}
#[tauri::command]
pub fn capture_history(app: AppHandle) -> Result<Vec<Event>, String> {
    let _guard = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut events = load(&path(&app)?);
    events.reverse();
    events.truncate(LIMIT);
    Ok(events)
}
pub fn observe(
    app: &AppHandle,
    before: &crate::supervisor::SupervisorState,
    now: &crate::supervisor::SupervisorState,
) {
    let game = now.game.as_deref();
    if now.engine_error != before.engine_error {
        if let Some(e) = &now.engine_error {
            record(app, "engine-error", game, e);
        }
    }
    if now.game != before.game {
        record(
            app,
            "game",
            game,
            &format!("Capture target: {}", game.unwrap_or("no game")),
        );
    }
    if now.buffer_active != before.buffer_active {
        record(
            app,
            "recording",
            game,
            if now.buffer_active {
                "Replay buffer armed"
            } else {
                "Replay buffer stopped"
            },
        );
    }
    if now.connected && !before.connected {
        record(app, "recovery", game, "Capture engine connected");
    }
    for (kind, was, is) in [
        ("render-lag", before.render_lag, now.render_lag),
        ("encoder-lag", before.encoder_lag, now.encoder_lag),
    ] {
        if was != is {
            record(
                app,
                kind,
                game,
                if is {
                    "Sustained dropped frames detected"
                } else {
                    "Frame delivery recovered"
                },
            );
        }
    }
}

#[tauri::command]
pub fn record_capture_check(
    app: AppHandle,
    scenario: String,
    input: String,
    picture: bool,
    audio: bool,
) -> Result<(), String> {
    if scenario.len() > 80 || !picture || !audio || !std::path::Path::new(&input).is_file() {
        return Err(
            "Review a saved sample and confirm both picture and expected audio first.".into(),
        );
    }
    record_inner(
        &app,
        "manual-check",
        None,
        &format!("{scenario}: picture and audio confirmed in {input}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_retains_only_the_latest_200_events_across_reloads() {
        let path =
            std::env::temp_dir().join(format!("clipforge-health-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        for at in 0..205 {
            persist(
                &path,
                Event {
                    at,
                    kind: "recovery".into(),
                    game: Some("test.exe".into()),
                    message: "Capture recovered".into(),
                    render_lag_pct: 2.5,
                    encoder_lag_pct: 0.0,
                },
            )
            .unwrap();
        }
        let events = load(&path);
        assert_eq!(events.len(), 200);
        assert_eq!(events[0].at, 5);
        assert_eq!(events[199].at, 204);
        assert_eq!(events[0].render_lag_pct, 2.5);
        std::fs::remove_file(path).unwrap();
    }
}
