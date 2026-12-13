#[cfg(test)]
mod capture_regression;
mod capture_history;
mod export_jobs;
mod autoclip;
mod gamesources;
mod gameicons;
mod audiodevices;
mod screenkills;
mod highlights;
mod hunger;
mod chronology;
mod session;
mod valmatch;
mod matchdata;
mod league;
mod backup;
mod clips;
mod elevation;
mod engine;
mod fullscreen;
mod gpu;
mod health;
mod logs;
mod obs;
mod picture;
mod processing;
mod setup;
mod share;
mod supervisor;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// The main window, built here rather than in tauri.conf.json because its
/// WebView2 flags depend on a setting (and only apply at launch).
fn build_main_window(app: &tauri::AppHandle) -> tauri::Result<()> {
    let mut args = String::from("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection");
    // WebView2 drops what it drew while another window fully covers it,
    // so switching back shows a dark frame first. Opt-in: covered, it keeps
    // drawing (Settings > Advanced > Keep window drawn when covered).
    let settings = clips::load_settings_inner(app);
    if settings.keep_window_drawn {
        args.push_str(",CalculateNativeWinOcclusion");
    }
    args.push_str(" --enable-blink-features=AudioVideoTracks");
    // Windows "Animation effects" off reaches every app as
    // prefers-reduced-motion. ClipForge animates regardless unless its own
    // setting (Settings > Advanced > Reduce motion) says not to.
    args.push_str(if settings.reduce_motion { " --force-prefers-reduced-motion" } else { " --force-prefers-no-reduced-motion" });
    tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
        .title("ClipForge")
        .inner_size(1280.0, 800.0)
        .min_inner_size(960.0, 620.0)
        .decorations(false)
        .additional_browser_args(&args)
        .build()?;
    Ok(())
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Milliseconds since app start of the last accepted hotkey press.
/// Used by `should_accept_press` to throttle hotkey spam.
static LAST_SAVE_MS: AtomicU64 = AtomicU64::new(0);

/// Set by the short-clip hotkey; the next saved replay gets trimmed
/// down to the last N seconds.
pub static PENDING_SHORT: AtomicBool = AtomicBool::new(false);

/// Currently registered hotkeys: (full save, short save).
struct Hotkeys(Mutex<(Shortcut, Shortcut)>);

/// Decide whether a hotkey press should trigger a replay save.
///
/// OBS rejects a SaveReplayBuffer request while the previous flush is
/// still writing, and mashing the hotkey mid-fight would otherwise
/// produce a burst of overlapping clips of the same moment.
///
/// `now_ms` is milliseconds since app start; `LAST_SAVE_MS` holds the
/// value of the last accepted press (0 = never).
fn should_accept_press(now_ms: u64) -> bool {
    // 3s cooldown, presses inside it are dropped (not sliding — a held
    // key must not postpone the next allowed save indefinitely).
    const COOLDOWN_MS: u64 = 3000;
    let last = LAST_SAVE_MS.load(Ordering::Relaxed);
    if last != 0 && now_ms.saturating_sub(last) < COOLDOWN_MS {
        return false;
    }
    LAST_SAVE_MS.store(now_ms.max(1), Ordering::Relaxed);
    true
}

/// Windows is logging off, restarting or shutting down.
fn session_ending() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

fn normalize_hotkey(raw: &str) -> String {
    raw.split('+')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("+")
}

/// A global hotkey without a modifier steals that key from every app, so
/// bare keys are limited to ones nothing types with.
fn check_modifier(hotkey: &str) -> Result<(), String> {
    let parts: Vec<&str> = hotkey.split('+').collect();
    let key = parts.last().copied().unwrap_or_default();
    let bare_ok = matches!(key, "pause" | "scrolllock" | "insert")
        || key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    if parts.len() == 1 && !bare_ok {
        return Err(format!("'{hotkey}' needs Ctrl, Alt or Shift (only F-keys, Pause, Scroll Lock and Insert work alone)"));
    }
    Ok(())
}

fn parse_hotkeys(save: &str, short: &str) -> Result<(Shortcut, Shortcut), String> {
    let save_n = normalize_hotkey(save);
    let short_n = normalize_hotkey(short);
    check_modifier(&save_n)?;
    check_modifier(&short_n)?;
    let save: Shortcut = save_n
        .parse()
        .map_err(|_| format!("'{save_n}' is not a valid hotkey"))?;
    let short: Shortcut = short_n
        .parse()
        .map_err(|_| format!("'{short_n}' is not a valid hotkey"))?;
    if save == short {
        return Err("hotkeys must differ".into());
    }
    Ok((save, short))
}

/// Swap registered hotkeys atomically: if the new pair cannot be
/// registered (conflict with another app), the old pair is restored.
fn register_hotkeys(app: &AppHandle, save: Shortcut, short: Shortcut) -> Result<(), String> {
    let gs = app.global_shortcut();
    let old = app.try_state::<Hotkeys>().map(|s| *s.0.lock().unwrap());

    let _ = gs.unregister_all();
    let result = gs
        .register(save)
        .and_then(|()| gs.register(short))
        .map_err(|e| e.to_string());

    if result.is_err() {
        let _ = gs.unregister_all();
        if let Some((old_save, old_short)) = old {
            let _ = gs.register(old_save);
            let _ = gs.register(old_short);
        }
        return result.map(|_| ()).map_err(|e| format!("could not register (in use by another app?): {e}"));
    }

    if let Some(state) = app.try_state::<Hotkeys>() {
        *state.0.lock().unwrap() = (save, short);
    }
    Ok(())
}

/// Sync the login-autostart registration with the setting. Installed builds
/// only, so the registry never points at a dev target/debug exe. Runs at
/// boot and on every settings save: enabling it unconditionally at boot
/// made "don't start with Windows" impossible.
pub fn apply_launch_at_login(app: &AppHandle, enabled: bool) {
    #[cfg(not(debug_assertions))]
    {
        use tauri_plugin_autostart::ManagerExt;
        let autolaunch = app.autolaunch();
        let _ = if enabled { autolaunch.enable() } else { autolaunch.disable() };
    }
    #[cfg(debug_assertions)]
    let _ = (app, enabled);
}

fn pending_update_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("pending_update.json"))
}

/// Written right before an update installs; consumed by the first boot of
/// the new version to show its release notes.
fn save_pending_update(app: &AppHandle, version: &str, notes: Option<&str>) {
    if let Some(path) = pending_update_path(app) {
        let raw = serde_json::json!({
            "version": version,
            "notes": notes.unwrap_or(""),
        });
        let _ = std::fs::write(path, raw.to_string());
    }
}

/// A line from the UI (player diagnostics) into the app log.
#[tauri::command]
fn ui_log(msg: String) {
    logs::line(&format!("ui: {}", msg.chars().take(500).collect::<String>()));
}

/// Release notes of the update that just installed — Some only on the first
/// launch of the version they belong to, then consumed.
#[tauri::command]
fn take_update_notes(app: AppHandle) -> Option<serde_json::Value> {
    let path = pending_update_path(&app)?;
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    // A mismatched version means the install never actually landed.
    (val["version"].as_str() == Some(app.package_info().version.to_string().as_str()))
        .then_some(val)
}

/// Pause/resume the replay buffer manually. Paused wins over auto-manage:
/// the supervisor stops the buffer (usually within a tick) and won't re-arm
/// until unpaused. Session-only — a restart clears it.
#[tauri::command]
fn set_buffer_paused(paused: bool) {
    supervisor::BUFFER_PAUSED.store(paused, Ordering::Relaxed);
}

/// Suspend the global hotkeys while the user records a new combo in
/// Settings. Registered combos are swallowed by Windows before the webview
/// sees them, so without this pressing the current hotkey (to re-bind it or
/// build on it) saved a clip instead of being captured.
#[tauri::command]
fn set_hotkeys_paused(app: AppHandle, paused: bool) -> Result<(), String> {
    let gs = app.global_shortcut();
    if paused {
        return gs.unregister_all().map_err(|e| e.to_string());
    }
    let (save, short) = match app.try_state::<Hotkeys>() {
        Some(state) => *state.0.lock().unwrap(),
        None => return Ok(()),
    };
    register_hotkeys(&app, save, short)
}

/// Rebind hotkeys live and persist them to settings.
#[tauri::command]
fn set_hotkeys(app: AppHandle, save: String, short: String) -> Result<(), String> {
    let (save_sc, short_sc) = parse_hotkeys(&save, &short)?;
    register_hotkeys(&app, save_sc, short_sc)?;
    let mut settings = clips::load_settings_inner(&app);
    settings.hotkey_save = normalize_hotkey(&save);
    settings.hotkey_short = normalize_hotkey(&short);
    clips::save_settings(app, settings)
}

/// Watch the clips folder and tell the frontend when files change.
/// Self-healing: re-targets when `clips_dir` changes (first-run relocation,
/// user edits in Settings) and retries when the folder doesn't exist yet.
fn spawn_dir_watcher(app: AppHandle) {
    std::thread::spawn(move || {
        use notify::{RecursiveMode, Watcher};
        loop {
            let dir = clips::load_settings_inner(&app).clips_dir;
            if !std::path::Path::new(&dir).exists() {
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }

            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let mut watcher = match notify::recommended_watcher(
                move |event: Result<notify::Event, notify::Error>| {
                    if let Ok(event) = event {
                        // Thumbnail writes would loop refresh -> gen -> refresh;
                        // a session recording writes constantly, and match
                        // records change all game.
                        let relevant = event.paths.iter().any(|p| {
                            let p = p.to_string_lossy();
                            !p.contains(".thumbs") && !p.contains(".sessions") && !p.contains(".matches")
                        });
                        if relevant {
                            let _ = tx.send(());
                        }
                    }
                },
            ) {
                Ok(w) => w,
                Err(_) => return,
            };
            if watcher
                .watch(std::path::Path::new(&dir), RecursiveMode::NonRecursive)
                .is_err()
            {
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }

            loop {
                match rx.recv_timeout(std::time::Duration::from_secs(5)) {
                    Ok(()) => {
                        // Debounce: a save/trim touches the file many times.
                        while rx
                            .recv_timeout(std::time::Duration::from_millis(700))
                            .is_ok()
                        {}
                        let _ = app.emit("clips-changed", ());
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        // Periodically check whether the folder moved.
                        if clips::load_settings_inner(&app).clips_dir != dir {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // Drop this watcher and re-create it against the new folder.
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // "Run with admin rights": a normal launch hands off to the elevated
    // scheduled task and exits. Installed builds only (the task points at
    // the installed exe).
    #[cfg(not(debug_assertions))]
    if elevation::hand_off_if_wanted() {
        return;
    }
    // Login autostart passes --hidden; it survives the hand-off via a file.
    logs::init();
    gpu::prefer_high_performance();
    let start_hidden = std::env::args().any(|a| a == "--hidden")
        || elevation::handed_off_args().iter().any(|a| a == "--hidden");
    let app_start = std::time::Instant::now();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // Second launch just brings the existing window forward.
            show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(obs::CurrentGame::default())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let (save, short) = match app.try_state::<Hotkeys>() {
                        Some(state) => *state.0.lock().unwrap(),
                        None => return,
                    };
                    let is_short = *shortcut == short;
                    if !is_short && *shortcut != save {
                        return;
                    }
                    let now_ms = app_start.elapsed().as_millis() as u64;
                    let kind = if is_short { "short save" } else { "save" };
                    if !should_accept_press(now_ms) {
                        logs::line(&format!("hotkey: {kind} ignored (cooldown)"));
                        return;
                    }
                    logs::line(&format!("hotkey: {kind}"));
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        match obs::save_replay(&app, is_short).await {
                            Ok(()) => {}
                            Err(e) => {
                                logs::line(&format!("save failed: {e}"));
                                obs::notify_failure(&app, "Clip not saved", &e);
                                let _ = app.emit("clip-error", e);
                            }
                        }
                    });
                })
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            // Login start goes straight to the tray — no window popup.
            Some(vec!["--hidden"]),
        ))
        .setup(move |app| {
            processing::init(app.handle());
            build_main_window(app.handle())?;
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(supervisor::run(handle));
            tauri::async_runtime::spawn(autoclip::run(app.handle().clone()));
            tauri::async_runtime::spawn(league::run(app.handle().clone()));
            gameicons::seed(app.handle().clone(), clips::load_settings_inner(app.handle()).game_exes);
            {
                // Finish sessions a crash left half-done.
                let dir = clips::load_settings_inner(app.handle()).clips_dir;
                tauri::async_runtime::spawn_blocking(move || session::recover(&dir));
            }
            {
                // Old full matches go even on days nothing new is saved.
                let h = app.handle().clone();
                tauri::async_runtime::spawn_blocking(move || {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    let _ = clips::prune_old_sessions(&h);
                });
            }
            screenkills::run(app.handle().clone());
            hunger::run(app.handle().clone());

            // Silent self-update from GitHub Releases. Checks shortly after
            // launch and then every 30 minutes — a failed check (offline at
            // boot when autostart races the network, GitHub hiccup) retries
            // instead of silently giving up until the next launch.
            let update_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                use tauri_plugin_updater::UpdaterExt;
                let mut delay = std::time::Duration::from_secs(15);
                loop {
                    tokio::time::sleep(delay).await;
                    delay = std::time::Duration::from_secs(30 * 60);
                    let Ok(updater) = update_handle.updater() else {
                        continue;
                    };
                    let Ok(Some(update)) = updater.check().await else {
                        continue;
                    };
                    // On Windows the installer terminates the app to replace
                    // it — never begin while a game is running (buffer armed,
                    // maybe mid-match). Wait here, BEFORE the install.
                    loop {
                        let game_running = update_handle
                            .state::<obs::CurrentGame>()
                            .0
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                            .is_some();
                        if !game_running {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    }
                    let _ = update_handle.emit("update-installing", update.version.clone());
                    // Stash the release notes so the first boot of the new
                    // version can show a "what's new" popup.
                    save_pending_update(&update_handle, &update.version, update.body.as_deref());
                    if update.download_and_install(|_, _| {}, || {}).await.is_ok() {
                        update_handle.restart();
                    }
                }
            });

            let settings = clips::load_settings_inner(app.handle());
            let (save, short) =
                parse_hotkeys(&settings.hotkey_save, &settings.hotkey_short)
                    .unwrap_or_else(|_| parse_hotkeys("alt+f10", "shift+alt+f10").unwrap());
            app.manage(Hotkeys(Mutex::new((save, short))));
            if let Err(e) = register_hotkeys(app.handle(), save, short) {
                logs::line(&format!("hotkeys not registered: {e}"));
                obs::notify_failure(
                    app.handle(),
                    "ClipForge hotkey not active",
                    &format!(
                        "{} is already used by another app — open Settings to rebind it. ({e})",
                        settings.hotkey_save
                    ),
                );
            }

            let _ = app
                .asset_protocol_scope()
                .allow_directory(&settings.clips_dir, true);
            gameicons::allow_assets(app.handle());
            spawn_dir_watcher(app.handle().clone());

            apply_launch_at_login(app.handle(), settings.launch_at_login);

            // Launched by autostart: stay in the tray, everything else
            // (OBS launch, buffer management) runs headless as usual.
            if start_hidden {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            // Tray icon: left-click shows the window, menu has show/quit.
            let show = MenuItem::with_id(app, "show", "Show ClipForge", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            TrayIconBuilder::with_id("main-tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("ClipForge")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides to tray; supervisor and hotkey
            // keep running. Quit lives in the tray menu.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .invoke_handler(tauri::generate_handler![
            obs::obs_connect,
            obs::obs_status,
            obs::start_replay_buffer,
            obs::save_replay_cmd,
            obs::save_setup_replay,
            clips::prepare_setup_sample,
            obs::apply_obs_config,
            obs::add_game_capture_source,
            obs::remove_game_capture_source,
            obs::list_game_capture_sources,
            obs::test_capture_source,
            clips::load_settings,
            clips::save_settings,
            clips::reset_settings,
            clips::remove_watched_game,
            clips::list_clips,
            clips::trim_clip,
            clips::delete_clip,
            clips::recycle_clip,
            clips::restore_clip,
            clips::analyze_black,
            clips::convert_for_preview,
            processing::processing_jobs,
            clips::gen_thumbnails,
            clips::export_discord,
            export_jobs::render_export_job,
            export_jobs::cancel_export_job,
            clips::load_favorites,
            clips::toggle_favorite,
            clips::run_storage_cleanup,
            clips::list_audio_tracks,
            clips::clip_fps,
            clips::audio_track_roles,
            ui_log,
            clips::gen_waveform,
            clips::gen_waveforms,
            clips::export_montage,
            clips::export_gif,
            clips::export_frame,
            clips::rename_clip,
            clips::show_in_folder,
            clips::load_markers,
            matchdata::load_recording_metadata,
            matchdata::list_recording_metadata,
            clips::disk_free,
            clips::copy_clip,
            clips::gen_filmstrip,
            clips::extract_audio_tracks,
            setup::setup_status,
            setup::winget_install,
            setup::launch_obs,
            setup::list_running_apps,
            setup::obs_diagnostics,
            elevation::set_run_elevated,
            logs::open_logs,
            share::share_catbox,
            share::share_litterbox,
            share::share_r2,
            share::test_r2,
            share::share_health,
            share::share_youtube,
            share::share_streamable,
            share::list_share_links,
            share::save_share_link,
            share::copy_link,
            supervisor::supervisor_state,
            capture_history::capture_history,
            capture_history::record_capture_check,
            elevation::is_running_elevated,
            elevation::restart_elevated,
            elevation::ensure_admin_task,
            gameicons::list_game_icons,
            audiodevices::list_audio_devices,
            backup::backup_status,
            backup::backup_now,
            set_hotkeys,
            set_hotkeys_paused,
            set_buffer_paused,
            take_update_notes,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Any way out (tray Quit, updater restart, Windows shutdown)
            // stops the replay buffer and shuts the capture engine down
            // cleanly. Windows shutdown skips ExitRequested: tao turns the
            // first WM_ENDSESSION straight into Exit.
            static STOPPED: AtomicBool = AtomicBool::new(false);
            let stop_engine = |secs: u64| {
                if !STOPPED.swap(true, Ordering::Relaxed) {
                    export_jobs::cancel_all();
                    // The timeout must be built inside the runtime: tokio
                    // timers panic when created outside one.
                    let _ = tauri::async_runtime::block_on(async {
                        tokio::time::timeout(std::time::Duration::from_secs(secs), obs::stop_buffer_for_exit()).await
                    });
                }
            };
            match event {
                tauri::RunEvent::ExitRequested { .. } => stop_engine(15),
                tauri::RunEvent::Exit if session_ending() => {
                    // Windows allows ~5s here. Exit right after cleanup: the
                    // next window's WM_ENDSESSION would hit tao's destroyed
                    // event loop and panic ("cannot move state from Destroyed").
                    stop_engine(4);
                    app.cleanup_before_exit();
                    logs::line("Windows is shutting down; exited cleanly");
                    std::process::exit(0);
                }
                tauri::RunEvent::Exit => stop_engine(15),
                _ => {}
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names the Settings field produces (from KeyboardEvent.code) must
    /// parse as global shortcuts.
    #[test]
    fn captured_combos_parse() {
        for (save, short) in [
            ("alt+f10", "shift+alt+f10"),
            ("f9", "shift+f9"),
            ("ctrl+shift+1", "ctrl+shift+2"),
            ("alt+numpad1", "alt+numpad2"),
            ("alt+comma", "alt+period"),
            ("ctrl+backquote", "pause"),
            ("alt+x", "alt+space"),
        ] {
            assert!(parse_hotkeys(save, short).is_ok(), "{save} / {short}: {:?}", parse_hotkeys(save, short).err());
        }
    }

    #[test]
    fn bare_typing_keys_rejected() {
        assert!(parse_hotkeys("a", "alt+f10").is_err());
        assert!(parse_hotkeys("space", "alt+f10").is_err());
        assert!(parse_hotkeys("alt+f10", "alt+f10").is_err());
        assert!(parse_hotkeys("f24", "insert").is_ok());
    }
}
