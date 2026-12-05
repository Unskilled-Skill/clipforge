//! Clip saving and capture control on top of the embedded engine
//! (`engine.rs`). Command names predate the engine (they used to drive OBS
//! Studio over obs-websocket) and are kept so the frontend stays unchanged.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::Mutex;

use crate::engine::ENGINE;

/// Game currently detected by the supervisor, used to name new clips.
#[derive(Default)]
pub struct CurrentGame(pub std::sync::Mutex<Option<String>>);

/// Friendly names for exes whose stems make terrible labels.
const GAME_NAMES: &[(&str, &str)] = &[
    ("valorant-win64-shipping", "Valorant"),
    ("fortniteclient-win64-shipping", "Fortnite"),
    ("rainbowsix", "R6"),
    ("rainbowsix_dx11", "R6"),
    ("rainbowsix_be", "R6"),
    ("r5apex", "Apex"),
    ("r5apex_dx12", "Apex"),
    ("uagame", "ArenaBreakout"),
    ("cs2", "CS2"),
    ("league of legends", "LoL"),
    ("huntgame", "Hunt"),
    ("fsd-win64-shipping", "DeepRock"),
    ("overwatch", "Overwatch"),
    ("rocketleague", "RocketLeague"),
    ("helldivers2", "Helldivers"),
    ("gta5", "GTA"),
];

/// Friendly game name for messages ("Valorant", "CS2").
pub fn pretty_game_name(exe: &str) -> String {
    pretty_game(exe)
}

/// Prettify an exe name for filenames: known games get friendly labels,
/// the rest get generic suffixes stripped and the first letter uppercased.
fn pretty_game(exe: &str) -> String {
    let stem = exe.to_lowercase();
    let stem = stem.trim_end_matches(".exe");
    if let Some((_, name)) = GAME_NAMES.iter().find(|(k, _)| *k == stem) {
        return (*name).to_string();
    }
    let stem = stem
        .trim_end_matches("-win64-shipping")
        .trim_end_matches("client-win64-shipping")
        .trim_end_matches("_dx11")
        .trim_end_matches("_dx12")
        .trim_end_matches("_be")
        .trim_end_matches("-game")
        .replace(' ', "");
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => stem.to_string(),
    }
}

/// Short chimes embedded in the exe: rising = saved, falling = failed.
/// Our own sounds rather than Windows' system ones, which read as errors.
static SAVED_SOUND: &[u8] = include_bytes!("../sounds/clip-saved.wav");
static FAILED_SOUND: &[u8] = include_bytes!("../sounds/clip-failed.wav");

/// Play an embedded WAV without blocking (audible in-game feedback).
fn play(sound: &'static [u8]) {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    unsafe {
        let _ = PlaySoundW(PCWSTR(sound.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

/// `path`, or `name (2).ext`, `name (3).ext`… if it's taken (two saves in
/// the same second share a timestamp).
fn unique_path(path: std::path::PathBuf) -> std::path::PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(path)
}

/// Rename a fresh clip to carry the game name, feedback via chime + toast.
/// `keep_last` (short-clip hotkey, auto-clip event window) keeps only the
/// tail; `label` ("3K", "ACE") goes after the game name. Returns the clip's
/// final path.
async fn on_clip_saved(
    app: &AppHandle,
    path: std::path::PathBuf,
    keep_last: Option<f64>,
    label: Option<&str>,
    saved_at: std::time::Instant,
) -> String {
    let processing = crate::processing::begin(&path, "Saving clip");
    if let Some(secs) = keep_last {
        let _ = crate::clips::shorten_clip(&path.to_string_lossy(), secs).await;
    }

    let game = app
        .state::<CurrentGame>()
        .0
        .lock()
        .ok()
        .and_then(|g| g.clone());

    let final_path = match (&game, path.file_name()) {
        (Some(game), Some(file_name)) => {
            let new_name = format!(
                "{}{} {}",
                pretty_game(game),
                label.map(|l| format!(" {l}")).unwrap_or_default(),
                file_name.to_string_lossy().replacen("Replay ", "", 1)
            );
            let target = unique_path(path.with_file_name(new_name));
            match std::fs::rename(&path, &target) {
                Ok(()) => target,
                Err(_) => path,
            }
        }
        _ => path,
    };
    drop(processing);

    // The footage ends where the save was asked for, not when trimming and
    // renaming finished.
    crate::clips::set_footage_end(
        &final_path.to_string_lossy(),
        std::time::SystemTime::now() - saved_at.elapsed(),
    );
    crate::logs::line(&format!("clip saved: {}", final_path.display()));
    play(SAVED_SOUND);
    let _ = app
        .notification()
        .builder()
        .title("Clip saved")
        .body(
            final_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        )
        .show();

    let final_str = final_path.to_string_lossy().replace('\\', "/");
    // Annotate the clip with recent kill positions (timeline markers).
    // The buffer ends at save time, so this works for hotkey saves too.
    crate::autoclip::write_kill_markers(&final_str, saved_at);
    if let Some(game)=game.as_deref() {
        if let Ok(duration)=crate::clips::probe_clip_duration(&final_str) {
            if duration.is_finite() && duration > 0.0 {
                if let Some(start)=saved_at.checked_sub(std::time::Duration::from_secs_f64(duration)) { crate::matchdata::write_recording(&final_str,game,start,saved_at,false); }
            }
        }
    }

    let _ = app.emit("clip-saved", ClipSaved { path: final_str.clone() });

    // A black clip from the game hook means the hook attached but isn't
    // seeing the game (some anti-cheat/overlay setups). Window capture
    // works there, so switch that game over for every clip after this one.
    // A black window-capture clip has no further method to fall back to:
    // just say so, so it isn't discovered matches later.
    if let Some(game) = game.clone() {
        let settings = crate::clips::load_settings_inner(app);
        let hooked = !settings.window_capture_games.iter().any(|g| g.eq_ignore_ascii_case(&game));
        if crate::clips::ffmpeg_available() {
            let (app, path) = (app.clone(), final_str.clone());
            tauri::async_runtime::spawn(async move {
                if !crate::clips::analyze_black(path.clone()).await.is_ok_and(|a| a.is_black) {
                    return;
                }
                if hooked {
                    crate::logs::line(&format!("black clip from game hook: {path}"));
                    fall_back_to_window_capture(&app, &game, "Your last clip came out black.");
                    return;
                }
                crate::logs::line(&format!("black clip from window capture: {path}"));
                // An admin game is already warned about by the supervisor.
                let g = game.clone();
                if blocking(move || Ok(crate::elevation::game_out_of_reach(&g))).await.unwrap_or(false) {
                    return;
                }
                notify_failure(
                    &app,
                    &format!("{} clip came out black", pretty_game(&game)),
                    "Window capture couldn't see the game. Switch the game to borderless or windowed \
                     mode, or try Game Capture in Settings → Games watched.",
                );
            });
        }
    }

    // Keep the folder under the storage cap; favorites survive.
    if let Err(error) = crate::clips::enforce_storage_cap_preserving(app, Some(&final_path)) {
        let _ = app.emit("clip-error", error);
    }
    final_str
}

/// Switch `exe` to window capture for good (the game hook failed on it)
/// and tell the user why. The choice shows in Settings → Games watched,
/// where they can switch back.
pub fn fall_back_to_window_capture(app: &AppHandle, exe: &str, why: &str) {
    let mut settings = crate::clips::load_settings_inner(app);
    if settings.window_capture_games.iter().any(|g| g.eq_ignore_ascii_case(exe)) {
        return;
    }
    // A game running as admin blocks every capture method alike; switching
    // wouldn't help, and the supervisor already says to run as admin.
    if crate::elevation::game_out_of_reach(exe) {
        crate::logs::line(&format!("{exe}: not switching capture method ({why}); the game runs as admin"));
        return;
    }
    settings.window_capture_games.push(exe.to_lowercase());
    crate::logs::line(&format!("{exe}: falling back to window capture ({why})"));
    if crate::clips::save_settings(app.clone(), settings).is_err() {
        return;
    }
    let _ = app
        .notification()
        .builder()
        .title(format!("{} now uses window capture", pretty_game(exe)))
        .body(format!("{why} ClipForge switched capture methods so your clips show the game."))
        .show();
    let _ = app.emit("capture-fallback", exe.to_string());
}

/// Surface a failure the same way a save success is surfaced — chime + OS
/// notification, not just an in-app banner. The app is normally minimized
/// or behind a fullscreen game exactly when this matters (hotkey pressed,
/// startup hotkey registration failed), so anything window-only is
/// invisible at the moment a friend would actually need to see it.
pub fn notify_failure(app: &AppHandle, title: &str, reason: &str) {
    play(FAILED_SOUND);
    let _ = app.notification().builder().title(title).body(reason).show();
}

#[derive(Serialize, Clone)]
pub struct ObsStatus {
    pub connected: bool,
    pub replay_buffer_active: bool,
    pub obs_version: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct ClipSaved {
    pub path: String,
}

fn status() -> ObsStatus {
    let info = ENGINE.info();
    ObsStatus {
        connected: ENGINE.is_running(),
        replay_buffer_active: info.active,
        obs_version: info.version,
    }
}

/// Run blocking engine work off the async runtime.
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Kept for the frontend's "connect" button: the supervisor starts the
/// engine, so this only reports its state (or why it failed to start).
#[tauri::command]
pub async fn obs_connect() -> Result<ObsStatus, String> {
    match ENGINE.error.lock().ok().and_then(|e| e.clone()) {
        Some(error) if !ENGINE.is_running() => Err(error),
        _ => Ok(status()),
    }
}

#[tauri::command]
pub async fn obs_status() -> Result<ObsStatus, String> {
    Ok(status())
}

/// Push all ClipForge-managed capture settings (clips folder, encoder,
/// bitrate, buffer length, video size, voice-chat app) to the engine now.
/// Output changes wait for the buffer to stop if it's recording.
#[tauri::command]
pub async fn apply_obs_config(app: AppHandle) -> Result<(), String> {
    let _ = app.emit("obs-config-applying", ());
    let settings = crate::clips::load_settings_inner(&app);
    let result = blocking(move || crate::setup::apply_all(&settings)).await;
    let _ = app.emit("obs-config-applied", ());
    result
}

#[tauri::command]
pub async fn start_replay_buffer() -> Result<(), String> {
    blocking(crate::setup::start_buffer).await
}

/// When the last replay save was requested. The supervisor won't stop the
/// buffer right after a save (the flush may still be writing).
pub static LAST_SAVE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
static SAVE_GATE: Mutex<()> = Mutex::const_new(());

/// Quitting ClipForge stops the buffer and shuts the engine down. A save
/// still flushing is allowed to finish first (it holds the save gate).
pub async fn stop_buffer_for_exit() {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), SAVE_GATE.lock()).await;
    let _ = blocking(|| {
        ENGINE.shutdown();
        Ok(())
    })
    .await;
}

/// Flush the replay buffer to disk. `short` trims the clip to its last N
/// seconds (short-clip hotkey).
pub async fn save_replay(app: &AppHandle, short: bool) -> Result<(), String> {
    let keep_last = short.then(|| crate::clips::load_settings_inner(app).short_clip_seconds);
    save_replay_path(app, keep_last, None).await.map(|_| ())
}

/// Save, then keep only the last `keep_last` seconds (auto-clip windows),
/// naming the clip with `label` ("3K", "ACE") if given.
/// Returns the saved clip's path.
pub async fn save_replay_keep(app: &AppHandle, keep_last: f64, label: Option<&str>) -> Result<String, String> {
    save_replay_path(app, Some(keep_last), label).await
}

/// Below this the save itself can fail half-written (a 3-minute 1440p
/// replay is several hundred MB), so refuse up front with a clear reason.
const MIN_FREE_BYTES: u64 = 1 << 30;

async fn save_replay_path(app: &AppHandle, keep_last: Option<f64>, label: Option<&str>) -> Result<String, String> {
    let _guard = SAVE_GATE
        .try_lock()
        .map_err(|_| "A clip is still saving. Wait for it to finish, then try again.")?;
    let saved_at = std::time::Instant::now();
    *LAST_SAVE.lock().unwrap() = Some(saved_at);
    if !ENGINE.is_running() {
        return Err("The capture engine isn't running yet. Give it a few seconds, then try again.".into());
    }
    if !ENGINE.buffer_active() {
        // Nothing recorded to save. Say why, in terms the player can act on.
        if crate::supervisor::BUFFER_PAUSED.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Recording is paused. Resume it (click PAUSED in the sidebar), then save again.".into());
        }
        let game = app.state::<CurrentGame>().0.lock().ok().and_then(|g| g.clone());
        if game.is_none() {
            return Err(
                "No game detected, so nothing is recording. Start a game, or add it in Settings → Games watched."
                    .into(),
            );
        }
        // A game runs but the buffer isn't up (it just started, or "Auto
        // buffer" is off): start it so the next save works.
        let _ = blocking(crate::setup::start_buffer).await;
        return Err("Recording just started. Play for a few seconds, then save again.".into());
    }
    let clips_dir = crate::clips::load_settings_inner(app).clips_dir;
    if crate::clips::disk_free(clips_dir).is_ok_and(|free| free < MIN_FREE_BYTES) {
        return Err("Your clips drive is almost full (under 1 GB free). Free up space or move the clips folder in Settings.".into());
    }
    let path = blocking(|| ENGINE.save()).await?;
    Ok(on_clip_saved(app, path, keep_last, label, saved_at).await)
}

#[tauri::command]
pub async fn save_setup_replay(app: AppHandle) -> Result<String, String> {
    save_replay_path(&app, None, None).await
}

#[tauri::command]
pub async fn save_replay_cmd(app: AppHandle) -> Result<(), String> {
    save_replay(&app, false).await
}

/// Capture method per game. The automatic hook (`game_capture`) follows the
/// detected game by exe; `window_capture` (WGC) is the per-game fallback for
/// games the hook shows black. Stored in settings, applied by the supervisor.
const CAPTURE_KINDS: [&str; 2] = ["window_capture", "game_capture"];

#[tauri::command]
pub async fn add_game_capture_source(app: AppHandle, exe: String, kind: String) -> Result<(), String> {
    let mut settings = crate::clips::load_settings_inner(&app);
    if settings.capture_blocked(&exe) {
        return Err(format!("{exe} is blocked. Remove it from the app blacklist first."));
    }
    if !CAPTURE_KINDS.contains(&kind.as_str()) {
        return Err(format!("unknown capture kind: {kind}"));
    }
    let exe = exe.trim().to_lowercase();
    settings.window_capture_games.retain(|g| *g != exe);
    if kind == "window_capture" {
        settings.window_capture_games.push(exe);
    }
    crate::clips::save_settings(app, settings)
}

#[tauri::command]
pub async fn remove_game_capture_source(app: AppHandle, exe: String) -> Result<(), String> {
    let mut settings = crate::clips::load_settings_inner(&app);
    settings
        .window_capture_games
        .retain(|g| !g.eq_ignore_ascii_case(exe.trim()));
    crate::clips::save_settings(app, settings)
}

#[derive(Serialize)]
pub struct GameSource {
    pub exe: String,
    pub kind: String,
}

/// Games switched to window capture (everything else uses the hook).
#[tauri::command]
pub async fn list_game_capture_sources(app: AppHandle) -> Result<Vec<GameSource>, String> {
    Ok(crate::clips::load_settings_inner(&app)
        .window_capture_games
        .into_iter()
        .map(|exe| GameSource { exe, kind: "window_capture".into() })
        .collect())
}

#[derive(Serialize)]
pub struct CaptureTest {
    pub capturing: bool,
    /// Why it isn't: "not_running" (another game, or none, is being
    /// captured) or "admin" (the game runs as admin, ClipForge doesn't).
    pub reason: Option<&'static str>,
}

/// Whether `name`'s game ("Capture: <exe>") currently has a picture (the
/// hook attached, or the window was found). Whether it's the game rather
/// than black is still confirmed by eye or a test clip.
#[tauri::command]
pub async fn test_capture_source(app: AppHandle, name: String) -> Result<CaptureTest, String> {
    let exe = name.strip_prefix("Capture: ").unwrap_or(&name).trim().to_string();
    let current = app.state::<CurrentGame>().0.lock().ok().and_then(|g| g.clone());
    if !current.is_some_and(|g| g.eq_ignore_ascii_case(&exe)) {
        return Ok(CaptureTest { capturing: false, reason: Some("not_running") });
    }
    if blocking({
        let exe = exe.clone();
        move || Ok(crate::elevation::game_out_of_reach(&exe))
    })
    .await?
    {
        return Ok(CaptureTest { capturing: false, reason: Some("admin") });
    }
    Ok(CaptureTest { capturing: ENGINE.info().game_hooked, reason: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_path_skips_taken_names() {
        let dir = std::env::temp_dir().join(format!("cf-unique-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Valheim 2026-10-04 12-00-00.mp4");
        assert_eq!(unique_path(clip.clone()), clip);
        std::fs::write(&clip, b"").unwrap();
        assert_eq!(unique_path(clip.clone()), dir.join("Valheim 2026-10-04 12-00-00 (2).mp4"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn friendly_game_names() {
        assert_eq!(pretty_game("valorant-win64-shipping.exe"), "Valorant");
        assert_eq!(pretty_game("deadlock.exe"), "Deadlock");
        assert_eq!(pretty_game("MyGame-Win64-Shipping.exe"), "Mygame");
    }
}
