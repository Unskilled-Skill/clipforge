use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;

/// Spawn console tools without flashing a console window (GUI apps on
/// Windows give children a fresh console unless CREATE_NO_WINDOW is set).
pub fn hidden_cmd(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Set by the supervisor while a watched game is running.
pub static GAME_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// ffmpeg (thumbnails, waveforms, scans, trims, exports) must never cost the
/// game frames: below-normal priority always, idle priority while a game
/// runs, so it only ever gets CPU the game leaves unused. A clip saved
/// mid-match triggers a probe + thumbnail right away; at normal priority that
/// work landed on the game's cores at the worst moment.
pub fn ffmpeg_cmd(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        let priority = if GAME_RUNNING.load(std::sync::atomic::Ordering::Relaxed) {
            IDLE_PRIORITY_CLASS
        } else {
            BELOW_NORMAL_PRIORITY_CLASS
        };
        cmd.creation_flags(CREATE_NO_WINDOW | priority);
    }
    cmd
}

use serde::{Deserialize, Serialize};

/// Run blocking work (ffmpeg, winget, disk scans) on tokio's blocking pool.
/// Calling `Command::output()` straight from an async command parks one of
/// the few async worker threads for the whole encode — enough long trims or
/// thumbnail scans and the supervisor's 3s OBS/buffer tick starts stalling.
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}
use tauri::{AppHandle, Emitter, Manager};

/// Run an ffmpeg command (output path already added) streaming its
/// `-progress pipe:1` reports as `export-progress` events, so long renders
/// show a real percentage instead of an indeterminate spinner. Call from a
/// blocking context (`spawn_blocking`) — reads the pipe synchronously.
fn run_ffmpeg_with_progress(
    app: &AppHandle,
    cmd: Command,
    total_secs: f64,
    label: &str,
) -> Result<(), String> {
    run_command_with_progress(cmd, total_secs, |pct| {
        let _ = app.emit("export-progress", serde_json::json!({ "label": label, "pct": pct }));
    })
}

fn run_command_with_progress(cmd: Command, total_secs: f64, progress: impl FnMut(f64)) -> Result<(), String> {
    run_command_with_control(cmd,total_secs,progress,None)
}
fn run_command_with_control(mut cmd: Command, total_secs: f64, mut progress: impl FnMut(f64), job: Option<crate::export_jobs::Control>) -> Result<(),String> {
    use std::io::BufRead;
    if let Some(job)=&job { job.check()?; }
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        if let Some(mut pipe) = stderr { let _ = pipe.read_to_end(&mut bytes); }
        bytes
    });
    let stdout=child.stdout.take();
    let child=std::sync::Arc::new(std::sync::Mutex::new(child));
    let done=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let monitor=job.clone().map(|job| {
        let child=child.clone(); let done=done.clone();
        std::thread::spawn(move || { while !done.load(std::sync::atomic::Ordering::Relaxed) {
            if job.check().is_err() { let _=child.lock().unwrap().kill(); break; }
            std::thread::sleep(std::time::Duration::from_millis(100));
        } })
    });
    if let Some(stdout) = stdout {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            // ffmpeg quirk: out_time_ms is microseconds too (same as out_time_us).
            let us = line
                .strip_prefix("out_time_us=")
                .or_else(|| line.strip_prefix("out_time_ms="));
            if let Some(us) = us {
                if let Ok(us) = us.trim().parse::<f64>() {
                    let pct = ((us / 1_000_000.0) / total_secs.max(0.1) * 100.0).clamp(0.0, 100.0);
                    progress(pct);
                }
            }
        }
    }
    let status=loop { match child.lock().unwrap().try_wait() { Ok(Some(status))=>break Ok(status),Ok(None)=>{},Err(e)=>break Err(e) } std::thread::sleep(std::time::Duration::from_millis(50)); };
    done.store(true,std::sync::atomic::Ordering::Relaxed);
    if let Some(monitor)=monitor { let _=monitor.join(); }
    let status=status.map_err(|e|e.to_string())?;
    let stderr = errors.join().map_err(|_| "ffmpeg error reader failed")?;
    if let Some(job)=&job { job.check()?; }
    if !status.success() {
        return Err(String::from_utf8_lossy(&stderr).to_string());
    }
    Ok(())
}

pub(crate) fn reserve_output(path: PathBuf) -> Result<PathBuf, String> {
    let stem = path.file_stem().ok_or("bad output path")?.to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    for i in 0..10000 {
        let candidate = if i == 0 { path.clone() } else { path.with_file_name(format!("{stem} ({i}).{ext}")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Too many files with this output name".into())
}

pub const DEFAULT_CLIPS_DIR: &str = "D:/RECORDINGS/Clips";

/// Windows system processes that are never games. dwm.exe (the desktop
/// compositor) owns a monitor-sized window, so the fullscreen heuristic
/// once auto-learned it and every desktop focus started a "Dwm Session".
/// Blocking them here also strips them from saved game lists on load.
const SYSTEM_PROCESSES: &[&str] = &[
    "dwm.exe",
    "explorer.exe",
    "csrss.exe",
    "winlogon.exe",
    "logonui.exe",
    "lockapp.exe",
    "consent.exe",
    "taskmgr.exe",
    "sihost.exe",
    "ctfmon.exe",
    "fontdrvhost.exe",
    "rundll32.exe",
    "svchost.exe",
    "conhost.exe",
    "applicationframehost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "textinputhost.exe",
    "systemsettings.exe",
];

fn default_game_exes() -> Vec<String> {
    [
        "rainbowsix.exe",
        "rainbowsix_dx11.exe",
        "rainbowsix_be.exe",
        "cs2.exe",
        "valorant-win64-shipping.exe",
        "fortniteclient-win64-shipping.exe",
        "league of legends.exe",
        "r5apex.exe",
        "r5apex_dx12.exe",
        "overwatch.exe",
        "marathon.exe",
        "uagame.exe",
        "cod.exe",
        "helldivers2.exe",
        "gta5.exe",
        "rocketleague.exe",
        "deadlock.exe",
        "dota2.exe",
        "valheim.exe",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn default_true() -> bool {
    true
}

/// Settings from the OBS Studio era (websocket host/port/password, OBS path,
/// auto-connect, auto-launch) are gone; serde ignores them in old files.
#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub clips_dir: String,
    #[serde(default = "default_game_exes")]
    pub game_exes: Vec<String>,
    /// Apps excluded from detection and ClipForge's video capture sources.
    #[serde(default)]
    pub game_blacklist: Vec<String>,
    /// Games captured with window capture (WGC) instead of the game hook.
    #[serde(default)]
    pub window_capture_games: Vec<String>,
    /// RNNoise on the mic track.
    #[serde(default = "default_true")]
    pub mic_noise_suppression: bool,
    /// Noise gate on the mic, after RNNoise: "off", "light", "medium" or
    /// "strong". Mutes breathing and small sounds between words.
    #[serde(default = "default_mic_gate")]
    pub mic_gate: String,
    /// Start ClipForge with admin rights (via a scheduled task, no UAC
    /// prompt): GPU priority for capture, and anti-cheat games hook.
    #[serde(default)]
    pub run_elevated: bool,
    /// When a game runs as admin and ClipForge doesn't: "ask" (warn),
    /// "auto" (restart ClipForge as admin) or "never" (stay quiet).
    #[serde(default = "default_admin_rule")]
    pub admin_rule: String,
    /// Per-game overrides of `admin_rule`, keyed by lowercase exe.
    #[serde(default)]
    pub admin_rule_games: std::collections::BTreeMap<String, String>,
    /// Upload limit Discord exports are sized for, in MB (10 / 50 / 500).
    #[serde(default = "default_discord_mb")]
    pub discord_target_mb: f64,
    /// Voice-chat app whose audio gets its own recording track (Discord etc.).
    /// Superseded by `vc_exes`; still read when that list is empty.
    #[serde(default = "default_vc_exe")]
    pub vc_exe: String,
    /// Voice-chat apps, all recorded together on the Voice track.
    #[serde(default)]
    pub vc_exes: Vec<String>,
    /// Apps recorded on their own "Other apps" track (music, browser).
    #[serde(default)]
    pub other_apps: Vec<String>,
    /// What the Mix track holds: "everything" (all PC sound + mic) or
    /// "game_voice_mic" (keeps music and notifications out of clips).
    #[serde(default = "default_audio_mix")]
    pub audio_mix: String,
    /// WASAPI endpoint ids; "default" follows the Windows default device.
    #[serde(default = "default_device")]
    pub mic_device: String,
    #[serde(default = "default_device")]
    pub output_device: String,
    /// Tracks kept by default when exporting (0 = mix ... 5 = other apps).
    #[serde(default = "default_export_tracks")]
    pub export_tracks: Vec<u32>,
    /// Tracks the user wants recorded (0 = mix ... 5 = other apps). The mix
    /// is always recorded; voice and other apps only once apps are added.
    #[serde(default = "default_record_tracks")]
    pub record_tracks: Vec<u32>,
    /// Register the app to start (hidden, in the tray) at Windows login.
    #[serde(default = "default_true")]
    pub launch_at_login: bool,
    #[serde(default = "default_true")]
    pub auto_manage_buffer: bool,
    #[serde(default = "default_hotkey_save")]
    pub hotkey_save: String,
    #[serde(default = "default_hotkey_short")]
    pub hotkey_short: String,
    #[serde(default = "default_short_secs")]
    pub short_clip_seconds: f64,
    /// 0 disables the cap.
    #[serde(default = "default_max_storage_gb")]
    pub max_storage_gb: f64,
    /// Full match recordings older than this many days go to the Recycle
    /// Bin; their highlight clips stay. 0 keeps them for good.
    #[serde(default)]
    pub session_keep_days: u32,
    /// Keep the window drawn while another window covers it (no dark
    /// flash when switching back). Applies at the next launch.
    #[serde(default)]
    pub keep_window_drawn: bool,
    /// Turn off ClipForge's animations (player enlarge glide, panel
    /// transitions). Off by default: the app animates even when Windows has
    /// "Animation effects" off. The WebView flag applies at the next launch.
    #[serde(default)]
    pub reduce_motion: bool,
    /// Folder favorited clips are copied to after games (e.g. a Google
    /// Drive folder). Empty = backups off. See `backup.rs`.
    #[serde(default)]
    pub backup_dir: String,
    /// catbox.moe account userhash: uploads go to that account (needed
    /// when catbox refuses anonymous uploads). Empty = anonymous.
    #[serde(default)]
    pub catbox_userhash: String,
    /// Cloudflare R2 (S3 API) share target. All five must be set to use it.
    #[serde(default)]
    pub r2_account_id: String,
    #[serde(default)]
    pub r2_access_key_id: String,
    #[serde(default)]
    pub r2_secret: String,
    #[serde(default)]
    pub r2_bucket: String,
    /// Public base URL of the bucket (r2.dev or custom domain).
    #[serde(default)]
    pub r2_public_url: String,
    /// Litterbox link lifetime: 1h, 12h, 24h or 72h.
    #[serde(default = "default_litterbox_expiry")]
    pub litterbox_expiry: String,
    /// No longer read: kill detection always runs (per-game rules remain).
    /// Kept so older settings files still load and round-trip.
    #[serde(default)]
    pub auto_clip: bool,
    /// Seconds to wait after the last kill before saving (multikill window).
    #[serde(default = "default_auto_clip_delay")]
    pub auto_clip_delay_s: f64,
    /// No longer read: every game is recorded whole when the drive has room.
    /// Kept so older settings files still load and round-trip.
    #[serde(default = "default_true")]
    pub session_recording: bool,
    /// With session recording: cut each match's kills out of the session as
    /// clips when the game closes, instead of auto-clipping during play.
    #[serde(default = "default_true")]
    pub session_highlights: bool,
    /// After each Valorant match, check its auto clips against Riot's match
    /// details (remove ones without a kill, fix labels, add the result).
    #[serde(default = "default_true")]
    pub valorant_match_check: bool,
    /// Valorant: only auto-clip rounds with at least this many kills (1 =
    /// every kill). Superseded by `auto_clip_games["valorant"]`; still read
    /// as that rule's default so older settings keep their choice.
    #[serde(default = "default_min_kills")]
    pub auto_clip_min_kills: u32,
    /// Per-game auto-clip rules, keyed by `auto_clip_game_id`. A game with no
    /// entry is on, clipping every kill.
    #[serde(default)]
    pub auto_clip_games: std::collections::BTreeMap<String, GameClipRule>,
    /// Replay buffer length — how far back a clip reaches.
    #[serde(default = "default_replay_seconds")]
    pub replay_seconds: f64,
    /// Recording FPS (30/60/120).
    #[serde(default = "default_fps")]
    pub video_fps: u32,
    /// Output height; 0 = native canvas resolution.
    #[serde(default)]
    pub video_height: u32,
    /// Recording bitrate in Mbps.
    #[serde(default = "default_bitrate")]
    pub bitrate_mbps: f64,
    /// "auto" | "av1" | "hevc" | "h264" — mapped to this GPU's encoder.
    #[serde(default = "default_encoder")]
    pub encoder_pref: String,
}

fn default_replay_seconds() -> f64 {
    180.0
}
fn default_fps() -> u32 {
    60
}
/// 0 = auto (see `setup::target_bitrate_mbps`).
fn default_bitrate() -> f64 {
    0.0
}
fn default_encoder() -> String {
    "auto".into()
}
fn default_audio_mix() -> String {
    "everything".into()
}
fn default_mic_gate() -> String {
    "medium".into()
}
fn default_device() -> String {
    "default".into()
}
fn default_export_tracks() -> Vec<u32> {
    vec![0]
}
fn default_record_tracks() -> Vec<u32> {
    // Other apps (5) only once the user adds that track.
    (0..5).collect()
}
fn default_admin_rule() -> String {
    "ask".into()
}
fn default_discord_mb() -> f64 {
    10.0
}

fn default_min_kills() -> u32 {
    1
}

/// One game's auto-clip rule. `min_kills` counts kills in a round
/// (Valorant, CS2) or kills close together (Dota 2, League); games that
/// don't report kills ignore it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GameClipRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_min_kills")]
    pub min_kills: u32,
    /// League: assists open a clip window too. Ignored by other games.
    #[serde(default = "default_true")]
    pub assists: bool,
}

/// Stable id of a game with built-in auto-clip, from its exe. Other games
/// (custom log triggers) use their exe name.
pub fn auto_clip_game_id(exe: &str) -> String {
    let exe = exe.trim().to_lowercase();
    let id = match exe.as_str() {
        "valorant-win64-shipping.exe" => "valorant",
        "cs2.exe" => "cs2",
        "dota2.exe" => "dota2",
        "league of legends.exe" => "lol",
        "rocketleague.exe" => "rocketleague",
        "uagame.exe" => "arenabreakout",
        "valheim.exe" => "valheim",
        _ => return exe,
    };
    id.into()
}

fn default_litterbox_expiry() -> String {
    "72h".into()
}

fn default_auto_clip_delay() -> f64 {
    8.0
}

fn default_max_storage_gb() -> f64 {
    100.0
}

fn default_vc_exe() -> String {
    "discord.exe".into()
}
fn default_hotkey_save() -> String {
    "alt+f10".into()
}
fn default_hotkey_short() -> String {
    "shift+alt+f10".into()
}
fn default_short_secs() -> f64 {
    30.0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clips_dir: DEFAULT_CLIPS_DIR.into(),
            game_exes: default_game_exes(),
            game_blacklist: Vec::new(),
            window_capture_games: Vec::new(),
            mic_noise_suppression: true,
            mic_gate: default_mic_gate(),
            run_elevated: false,
            admin_rule: default_admin_rule(),
            admin_rule_games: Default::default(),
            discord_target_mb: default_discord_mb(),
            vc_exe: default_vc_exe(),
            vc_exes: Vec::new(),
            other_apps: Vec::new(),
            audio_mix: default_audio_mix(),
            mic_device: default_device(),
            output_device: default_device(),
            export_tracks: default_export_tracks(),
            record_tracks: default_record_tracks(),
            launch_at_login: true,
            auto_manage_buffer: true,
            hotkey_save: default_hotkey_save(),
            hotkey_short: default_hotkey_short(),
            short_clip_seconds: default_short_secs(),
            max_storage_gb: default_max_storage_gb(),
            session_keep_days: 0,
            keep_window_drawn: false,
            reduce_motion: false,
            backup_dir: String::new(),
            catbox_userhash: String::new(),
            r2_account_id: String::new(),
            r2_access_key_id: String::new(),
            r2_secret: String::new(),
            r2_bucket: String::new(),
            r2_public_url: String::new(),
            litterbox_expiry: default_litterbox_expiry(),
            auto_clip: false,
            auto_clip_delay_s: default_auto_clip_delay(),
            auto_clip_min_kills: default_min_kills(),
            auto_clip_games: Default::default(),
            session_recording: true,
            session_highlights: true,
            valorant_match_check: true,
            replay_seconds: default_replay_seconds(),
            video_fps: default_fps(),
            video_height: 0,
            bitrate_mbps: default_bitrate(),
            encoder_pref: default_encoder(),
        }
    }
}

fn favorites_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("favorites.json"))
}

#[tauri::command]
pub fn load_favorites(app: AppHandle) -> Result<Vec<String>, String> {
    let path = favorites_path(&app)?;
    read_favorites(&path)
}

impl Settings {
    /// Voice-chat apps to record: the list, or the older single app.
    /// Tracks actually recorded: the mix, plus every wanted track that has
    /// something to hold (no empty voice / other-apps tracks).
    pub fn recorded_tracks(&self) -> Vec<usize> {
        (0..6u32)
            .filter(|t| {
                *t == 0
                    || (self.record_tracks.contains(t)
                        && match t {
                            2 => !self.voice_apps().is_empty(),
                            5 => self.other_apps.iter().any(|a| !a.trim().is_empty()),
                            _ => true,
                        })
            })
            .map(|t| t as usize)
            .collect()
    }

    pub fn voice_apps(&self) -> Vec<String> {
        let list: Vec<String> = self.vc_exes.iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();
        if list.is_empty() && !self.vc_exe.trim().is_empty() {
            vec![self.vc_exe.trim().to_string()]
        } else {
            list
        }
    }

    /// The auto-clip rule for a game id (see `auto_clip_game_id`).
    pub fn clip_rule(&self, game: &str) -> GameClipRule {
        self.auto_clip_games.get(game).copied().unwrap_or(GameClipRule {
            enabled: true,
            min_kills: if game == "valorant" { self.auto_clip_min_kills } else { 1 },
            assists: true,
        })
        .normalized()
    }

    pub fn needs_admin_task(&self) -> bool {
        self.run_elevated || self.admin_rule == "auto"
            || self.admin_rule_games.values().any(|rule| rule == "auto")
    }

    /// The admin rule for one game: its override, else the default.
    pub fn admin_rule_for(&self, exe: &str) -> &str {
        let exe = exe.trim().to_lowercase();
        self.admin_rule_games.get(&exe).map(String::as_str).unwrap_or(&self.admin_rule)
    }

    pub fn capture_blocked(&self, exe: &str) -> bool {
        let exe = exe.trim().to_lowercase();
        matches!(exe.as_str(), "discord.exe" | "discordptb.exe" | "discordcanary.exe")
            || SYSTEM_PROCESSES.contains(&exe.as_str())
            || self.game_blacklist.iter().any(|g| g.trim().eq_ignore_ascii_case(&exe))
    }

    pub fn normalize_capture_apps(&mut self) {
        self.game_blacklist = self.game_blacklist.iter()
            .map(|g| g.trim().to_lowercase()).filter(|g| !g.is_empty()).collect();
        self.game_blacklist.sort();
        self.game_blacklist.dedup();
        self.game_exes = self.game_exes.iter()
            .map(|g| g.trim().to_lowercase())
            .filter(|g| !g.is_empty() && !self.capture_blocked(g)).collect();
    }
}

#[cfg(test)]
mod overlap_tests {
    use super::drop_overlapping_tracks;

    fn tracks(keep: &[u32], count: u32) -> Vec<u32> {
        let mut k: Vec<(u32, f32)> = keep.iter().map(|t| (*t, 1.0)).collect();
        let roles: Vec<String> = super::roles_from_names(&vec![None; count as usize]);
        drop_overlapping_tracks(&mut k, &roles);
        k.into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn mix_and_desktop_never_double_a_kept_track() {
        assert_eq!(tracks(&[0], 5), [0]);
        assert_eq!(tracks(&[0, 1], 5), [1]);
        assert_eq!(tracks(&[1, 3, 4], 5), [1, 4]);
        assert_eq!(tracks(&[3, 4], 5), [3, 4]);
        assert_eq!(tracks(&[1, 2, 4], 5), [1, 2, 4]);
        assert_eq!(tracks(&[0, 1], 3), [1]);
    }
}

impl GameClipRule {
    fn normalized(self) -> Self {
        Self { min_kills: self.min_kills.clamp(1, 5), ..self }
    }
}

#[cfg(test)]
mod audio_settings_tests {
    use super::*;

    #[test]
    fn older_settings_keep_their_voice_app_and_record_everything() {
        let old: Settings = serde_json::from_str(r#"{"clips_dir":"C:/Clips","vc_exe":"teamspeak.exe"}"#).unwrap();
        assert_eq!(old.voice_apps(), vec!["teamspeak.exe".to_string()]);
        assert_eq!(old.audio_mix, "everything");
        assert_eq!((old.mic_device.as_str(), old.output_device.as_str()), ("default", "default"));
        assert_eq!(old.export_tracks, vec![0]);
        let mut s = Settings::default();
        s.vc_exes = vec!["discord.exe".into(), " teamspeak.exe ".into(), "".into()];
        assert_eq!(s.voice_apps(), vec!["discord.exe".to_string(), "teamspeak.exe".to_string()]);
    }

    #[test]
    fn empty_tracks_are_not_recorded() {
        let mut s = Settings::default();
        s.vc_exe = String::new();
        assert_eq!(s.recorded_tracks(), vec![0, 1, 3, 4]);
        s.vc_exes = vec!["discord.exe".into()];
        s.other_apps = vec!["spotify.exe".into()];
        assert_eq!(s.recorded_tracks(), vec![0, 1, 2, 3, 4]);
        s.record_tracks.push(5);
        assert_eq!(s.recorded_tracks(), vec![0, 1, 2, 3, 4, 5]);
        s.record_tracks = vec![2, 4];
        assert_eq!(s.recorded_tracks(), vec![0, 2, 4]);
    }

    #[test]
    fn frame_rates_parse() {
        assert_eq!(parse_rate("60/1"), Some(60.0));
        assert!((parse_rate("30000/1001").unwrap() - 29.97).abs() < 0.01);
        assert_eq!(parse_rate("0/0"), None);
    }

    #[test]
    fn track_roles_come_from_names_or_the_old_layouts() {
        let named = |n: &[&str]| n.iter().map(|s| Some(s.to_string())).collect::<Vec<_>>();
        assert_eq!(roles_from_names(&named(&["mix", "game", "mic"])), vec!["mix", "game", "mic"]);
        assert_eq!(roles_from_names(&named(&["ClipForge Audio 1", "ClipForge Audio 3"])), vec!["mix", "voice"]);
        assert_eq!(roles_from_names(&[None, None, None, None, None]), vec!["mix", "game", "voice", "desktop", "mic"]);
        assert_eq!(roles_from_names(&[None, None, None]), vec!["mix", "desktop", "mic"]);
        assert_eq!(roles_from_names(&[None]), vec!["mix"]);
        let mut keep = vec![(0, 1.0), (1, 1.0), (2, 1.0)];
        drop_overlapping_tracks(&mut keep, &["mix", "game", "desktop"].map(String::from));
        assert_eq!(keep, vec![(1, 1.0)]);
    }
}

#[cfg(test)]
mod clip_rule_tests {
    use super::*;

    #[test]
    fn games_default_to_every_kill_and_valorant_keeps_its_old_minimum() {
        let mut settings = Settings::default();
        settings.auto_clip_min_kills = 3;
        assert_eq!(settings.clip_rule("valorant"), GameClipRule { enabled: true, min_kills: 3, assists: true });
        assert_eq!(settings.clip_rule("cs2"), GameClipRule { enabled: true, min_kills: 1, assists: true });
        settings.auto_clip_games.insert("valorant".into(), GameClipRule { enabled: false, min_kills: 0, assists: true });
        assert_eq!(settings.clip_rule("valorant"), GameClipRule { enabled: false, min_kills: 1, assists: true });
        let old: GameClipRule = serde_json::from_str(r#"{"enabled":true,"min_kills":2}"#).unwrap();
        assert!(old.assists, "rules saved before assist clips default to on");
        assert_eq!(auto_clip_game_id("VALORANT-Win64-Shipping.exe"), "valorant");
        assert_eq!(auto_clip_game_id("League of Legends.exe"), "lol");
        assert_eq!(auto_clip_game_id("MyGame.exe"), "mygame.exe");
        let old: Settings = serde_json::from_str(r#"{"clips_dir":"C:/Clips","auto_clip_min_kills":2}"#).unwrap();
        assert_eq!(old.clip_rule("valorant").min_kills, 2);
    }
}

#[cfg(test)]
mod admin_rule_tests {
    use super::*;

    #[test]
    fn automatic_rules_keep_the_admin_task_when_start_as_admin_is_off() {
        let mut settings = Settings::default();
        assert!(!settings.needs_admin_task());
        settings.run_elevated = true;
        assert!(settings.needs_admin_task());
        settings.run_elevated = false;
        settings.admin_rule = "auto".into();
        assert!(settings.needs_admin_task());
        settings.admin_rule = "ask".into();
        settings.admin_rule_games.insert("valorant.exe".into(), "auto".into());
        assert!(settings.needs_admin_task());
        settings.admin_rule_games.insert("valorant.exe".into(), "never".into());
        assert!(!settings.needs_admin_task());
    }

    #[test]
    fn per_game_override_beats_the_default_and_old_files_default_to_ask() {
        let mut settings = Settings::default();
        assert_eq!(settings.admin_rule_for("VALORANT-Win64-Shipping.exe"), "ask");
        settings.admin_rule_games.insert("valorant-win64-shipping.exe".into(), "auto".into());
        assert_eq!(settings.admin_rule_for(" VALORANT-Win64-Shipping.exe "), "auto");
        assert_eq!(settings.admin_rule_for("cs2.exe"), "ask");

        let old: Settings = serde_json::from_str(r#"{"clips_dir":"C:/Clips"}"#).unwrap();
        assert_eq!(old.admin_rule, "ask");
        assert!(old.admin_rule_games.is_empty());
        assert_eq!(old.discord_target_mb, 10.0);
    }
}

#[cfg(test)]
mod blacklist_tests {
    use super::*;

    #[test]
    fn blacklist_wins_over_watched_apps_and_survives_settings_roundtrip() {
        let mut settings = Settings::default();
        settings.game_exes = vec!["Discord.exe".into(), "SPOTIFY.EXE".into(), "cs2.exe".into()];
        settings.game_blacklist = vec![" Spotify.EXE ".into(), "spotify.exe".into()];
        settings.normalize_capture_apps();
        let loaded: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(loaded.game_exes, vec!["cs2.exe"]);
        assert_eq!(loaded.game_blacklist, vec!["spotify.exe"]);

        let mut settings = Settings::default();
        settings.game_exes = vec!["DWM.exe".into(), "hunger-win64-shipping.exe".into()];
        settings.normalize_capture_apps();
        assert_eq!(settings.game_exes, vec!["hunger-win64-shipping.exe"]);
        assert!(settings.capture_blocked(" Explorer.EXE "));
        assert!(loaded.capture_blocked("SPOTIFY.EXE"));
        assert!(loaded.capture_blocked("DiscordCanary.exe"));
        assert!(!loaded.capture_blocked("cs2.exe"));
    }
}

fn read_favorites(path: &std::path::Path) -> Result<Vec<String>, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn toggle_favorite(app: AppHandle, path: String) -> Result<Vec<String>, String> {
    let mut favs = load_favorites(app.clone())?;
    match favs.iter().position(|p| *p == path) {
        Some(i) => {
            favs.remove(i);
        }
        None => favs.push(path),
    }
    let raw = serde_json::to_string_pretty(&favs).map_err(|e| e.to_string())?;
    std::fs::write(favorites_path(&app)?, raw).map_err(|e| e.to_string())?;
    // A freshly starred clip gets backed up right away (outside games).
    crate::backup::maybe_run(&app, true);
    Ok(favs)
}

/// Open Explorer with the clip highlighted. A plain backend spawn instead of
/// the opener plugin's reveal, which needs a static path scope — the clips
/// folder is user-configurable so no scope could cover it.
#[tauri::command]
pub fn show_in_folder(path: String) -> Result<(), String> {
    hidden_cmd("explorer.exe")
        .arg(format!("/select,{}", path.replace('/', "\\")))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Sidecar with kill timestamps (seconds into the clip), written when an
/// auto-clip trigger knows where the kills landed. Lives in `.thumbs` next
/// to the other derived files so it's swept with them.
/// Stamp a clip's modified time with the moment its footage ends. The
/// library and the match timeline read a clip's span as
/// [modified - length, modified], so a time left from re-muxing or trimming
/// (seconds or minutes later) would put it in the wrong place.
pub fn set_footage_end(clip: &str, end: std::time::SystemTime) {
    if let Ok(f) = std::fs::File::options().write(true).open(clip) {
        let _ = f.set_modified(end);
    }
}

/// Cache entries include the container extension. Adopt unambiguous legacy
/// entries before use, without overwriting existing per-recording data.
pub(crate) fn cache_key(p: &std::path::Path) -> String {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
    if p.exists() { if let Some(parent) = p.parent() {
        let ambiguous = ["mp4", "mkv"].iter().any(|ext| {
            let sibling = p.with_extension(ext);
            sibling != p && sibling.exists()
        });
        let dir = parent.join(".thumbs");
        let legacy_exists = ["jpg", "markers.json", "match.json", "wave.png"].iter().any(|suffix| dir.join(format!("{stem}.{suffix}")).exists());
        if !ambiguous && legacy_exists {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let old = entry.file_name().to_string_lossy().to_string();
                    if let Some(suffix) = old.strip_prefix(&format!("{stem}.")) {
                        if suffix == "jpg" || suffix == "markers.json" || suffix == "match.json" || suffix.starts_with("wave") || suffix.starts_with("reel") {
                            let target = dir.join(format!("{name}.{suffix}"));
                            // hard_link is atomic and refuses an occupied target.
                            if std::fs::hard_link(entry.path(), &target).is_ok() {
                                let _ = std::fs::remove_file(entry.path());
                            } else if let Ok(mut out) = std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
                                let copied = std::fs::File::open(entry.path()).and_then(|mut input| std::io::copy(&mut input, &mut out)).and_then(|_| out.sync_all());
                                drop(out);
                                if copied.is_ok() { let _ = std::fs::remove_file(entry.path()); }
                                else { let _ = std::fs::remove_file(&target); }
                            }
                        }
                    }
                }
            }
        }
    }}
    name
}

pub fn markers_path(clip: &str) -> Option<PathBuf> {
    let p = PathBuf::from(clip);
    let stem = cache_key(&p);
    Some(p.parent()?.join(".thumbs").join(format!("{stem}.markers.json")))
}

pub fn read_markers(clip: &str) -> Vec<f64> {
    markers_path(clip)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn write_markers(clip: &str, markers: &[f64]) {
    let Some(path) = markers_path(clip) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(raw) = serde_json::to_string(markers) {
        let _ = std::fs::write(path, raw);
    }
}

/// Kill timestamps for a clip, seconds from its start. Empty when the clip
/// wasn't auto-clipped (or predates markers).
#[tauri::command]
pub fn load_markers(input: String) -> Vec<f64> {
    read_markers(&input)
}

/// Free bytes on the volume holding `dir` — the clips drive filling up makes
/// OBS silently fail to save, so the frontend warns before that happens.
#[tauri::command]
pub fn disk_free(dir: String) -> Result<u64, String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(&HSTRING::from(dir.as_str()), Some(&mut free), None, None)
            .map_err(|e| e.to_string())?;
    }
    Ok(free)
}

/// Put the clip file itself on the clipboard (CF_HDROP) — paste straight
/// into Discord/Explorer without exporting.
#[tauri::command]
pub fn copy_clip(path: String) -> Result<(), String> {
    copy_file_to_clipboard(&path)
}

/// Recycle oldest non-favorite clips until the folder fits the cap.
/// Returns how many clips were removed.
pub fn enforce_storage_cap(app: &AppHandle) -> Result<u32, String> {
    enforce_storage_cap_preserving(app, None)
}

/// Full match recordings past `session_keep_days` (newest first in, oldest
/// out). Favorites stay, and so does everything that isn't a recording.
fn expired_sessions<'a>(
    clips: &'a [ClipInfo],
    now_ms: u64,
    keep_days: u32,
    favorites: &[String],
    is_session: impl Fn(&ClipInfo) -> bool,
) -> Vec<&'a ClipInfo> {
    if keep_days == 0 {
        return Vec::new();
    }
    let cutoff = now_ms.saturating_sub(u64::from(keep_days) * 86_400_000);
    clips
        .iter()
        .filter(|c| c.modified_ms < cutoff && !favorites.contains(&c.path) && is_session(c))
        .collect()
}

/// Recycle full match recordings older than Settings › Storage › Keep full
/// matches. Highlights were cut from them as their own files, so those stay.
pub fn prune_old_sessions(app: &AppHandle) -> Result<u32, String> {
    prune_old_sessions_preserving(app, &[])
}

fn prune_old_sessions_preserving(app: &AppHandle, keep: &[PathBuf]) -> Result<u32, String> {
    let settings = load_settings_inner(app);
    if settings.session_keep_days == 0 {
        return Ok(0);
    }
    let favorites = cleanup_favorites(load_favorites(app.clone()))?;
    let clips = list_clips(settings.clips_dir)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let is_session = |c: &ClipInfo| {
        c.name.to_ascii_lowercase().contains(" session ")
            || crate::matchdata::read(&c.path).is_some_and(|d| d.is_session)
    };
    let mut removed = 0;
    for clip in expired_sessions(&clips, now_ms, settings.session_keep_days, &favorites, is_session) {
        if keep.iter().any(|p| p == std::path::Path::new(&clip.path)) { continue; }
        if trash::delete(&clip.path).is_ok() {
            remove_clip_leftovers(app, &clip.path);
            crate::logs::line(&format!("storage: recycled old full match {}", clip.name));
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn enforce_storage_cap_preserving(app: &AppHandle, keep: Option<&std::path::Path>) -> Result<u32, String> {
    enforce_storage_cap_preserving_many(app, &keep.into_iter().map(std::path::Path::to_path_buf).collect::<Vec<_>>())
}

pub fn enforce_storage_cap_preserving_many(app: &AppHandle, keep: &[PathBuf]) -> Result<u32, String> {
    // Protect the complete newly saved session and its highlights.
    let pruned = prune_old_sessions_preserving(app, keep)?;
    let settings = load_settings_inner(app);
    if settings.max_storage_gb <= 0.0 {
        return Ok(pruned);
    }
    let cap_bytes = (settings.max_storage_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    let favorites = cleanup_favorites(load_favorites(app.clone()))?;

    let clips = list_clips(settings.clips_dir)?;
    let mut total: u64 = clips.iter().map(|c| c.size_bytes).sum();
    if total <= cap_bytes {
        return Ok(pruned);
    }

    let mut removed = pruned;
    // list_clips is newest-first; walk from the oldest end.
    for clip in clips.iter().rev() {
        if total <= cap_bytes {
            break;
        }
        if favorites.contains(&clip.path) || keep.iter().any(|path| path == std::path::Path::new(&clip.path)) {
            continue;
        }
        if trash::delete(&clip.path).is_ok() {
            remove_clip_leftovers(app, &clip.path);
            total -= clip.size_bytes;
            removed += 1;
        }
    }
    Ok(removed)
}

#[tauri::command]
pub fn run_storage_cleanup(app: AppHandle) -> Result<u32, String> {
    enforce_storage_cap(&app)
}

fn cleanup_favorites(result: Result<Vec<String>, String>) -> Result<Vec<String>, String> {
    result.map_err(|e| format!("Storage cleanup stopped: couldn't read favorites. No clips were removed. {e}"))
}

#[cfg(test)]
mod storage_tests {
    use super::*;

    #[test]
    fn unreadable_favorites_block_cleanup() {
        let dir = std::env::temp_dir().join(format!("cf-favorites-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("favorites.json");
        std::fs::write(&path, b"{broken").unwrap();
        assert!(cleanup_favorites(read_favorites(&path)).is_err());
        // An unreadable path must not be confused with a missing first-run file.
        assert!(cleanup_favorites(read_favorites(&dir)).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(cleanup_favorites(read_favorites(&path)).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_old_full_matches_expire_and_favorites_stay() {
        let day = 86_400_000;
        let now = 100 * day;
        let clip = |name: &str, age_days: u64| ClipInfo { path: name.into(), name: name.into(), modified_ms: now - age_days * day, size_bytes: 1 };
        let clips = [
            clip("lol Session 2026-10-01 20-00-00.mp4", 10),
            clip("lol Session 2026-10-08 20-00-00.mp4", 3),
            clip("lol 2026-10-01 20-05-00.mp4", 10),
            clip("Valorant Session 2026-09-01 20-00-00.mp4", 40),
        ];
        let session = |c: &ClipInfo| c.name.contains(" Session ");
        let favorites = ["Valorant Session 2026-09-01 20-00-00.mp4".to_string()];
        let gone: Vec<_> = expired_sessions(&clips, now, 7, &favorites, session).iter().map(|c| c.name.as_str()).collect();
        assert_eq!(gone, ["lol Session 2026-10-01 20-00-00.mp4"]);
        // 0 = keep forever.
        assert!(expired_sessions(&clips, now, 0, &[], session).is_empty());
    }

    #[test]
    fn readable_favorites_remain_protected() {
        assert_eq!(cleanup_favorites(Ok(vec!["keeper.mp4".into()])).unwrap(), vec!["keeper.mp4"]);
        assert!(cleanup_favorites(Ok(vec![])).unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "requires a local ffmpeg installation"]
    async fn setup_sample_preserves_original_and_keeps_ten_seconds() {
        let ffmpeg = find_ffmpeg().expect("ffmpeg required for this media integration test");
        let dir = std::env::temp_dir().join(format!("cf-setup-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("sample.mp4");
        let output = ffmpeg_cmd(&ffmpeg).args([
            "-y", "-f", "lavfi", "-i", "testsrc=size=64x64:rate=10",
            "-f", "lavfi", "-i", "sine=frequency=440", "-t", "12",
            "-c:v", "libx264", "-g", "10", "-pix_fmt", "yuv420p", "-c:a", "aac",
        ]).arg(&input).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let original = std::fs::read(&input).unwrap();
        let sample = prepare_setup_sample(input.to_string_lossy().into()).await.unwrap();
        assert_eq!(std::fs::read(&input).unwrap(), original);
        let duration = probe_clip_duration(&sample).unwrap();
        assert!((9.5..=11.0).contains(&duration), "sample duration: {duration}");
        assert_eq!(audio_stream_count(&ffmpeg, &sample), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("settings.json"))
}

/// Settings cache keyed by file mtime — three background loops read
/// settings every few seconds; the file changes only on user edits.
static SETTINGS_CACHE: std::sync::Mutex<Option<(u64, Settings)>> = std::sync::Mutex::new(None);

pub fn load_settings_inner(app: &AppHandle) -> Settings {
    let mtime = settings_path(app)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    {
        let cache = SETTINGS_CACHE.lock().unwrap();
        if let Some((cached_mtime, settings)) = cache.as_ref() {
            if *cached_mtime == mtime {
                return settings.clone();
            }
        }
    }
    let settings = match load_settings(app.clone()) {
        Ok(settings) => settings,
        Err(error) => {
            // Never fall back to defaults silently: the next save of any
            // setting would write them over the user's whole config. Keep
            // the last good settings, and set the unreadable file aside.
            crate::logs::line(&format!("settings.json unreadable ({error}); keeping last good settings"));
            if let Ok(path) = settings_path(app) {
                let _ = std::fs::copy(&path, path.with_extension(format!("json.bad-{mtime}")));
            }
            let cached = SETTINGS_CACHE.lock().unwrap().as_ref().map(|(_, s)| s.clone());
            return cached.unwrap_or_default();
        }
    };
    *SETTINGS_CACHE.lock().unwrap() = Some((mtime, settings.clone()));
    settings
}

/// Loads settings, creating and localizing them on the spot for a brand new
/// user (no settings.json yet): a real clips folder that actually exists on
/// this machine. Without this, a new user's first frontend boot would
/// race the backend's own async localization and briefly see bogus defaults
/// (e.g. a dev machine's leftover clips folder).
pub(crate) fn has_saved_settings(app: &AppHandle) -> bool {
    settings_path(app).is_ok_and(|p| p.exists())
}

#[tauri::command]
pub fn load_settings(app: AppHandle) -> Result<Settings, String> {
    let path = settings_path(&app)?;
    let mut settings = if path.exists() {
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())?
    } else {
        Settings::default()
    };
    if !path.exists() { crate::setup::localize_settings(&app, &mut settings); }
    settings.normalize_capture_apps();
    Ok(settings)
}

/// Reset to defaults, then immediately re-run the same machine-specific
/// detection first launch does (the clips folder)
/// so the reset app is still fully set up, not just blanked.
#[tauri::command]
pub fn reset_settings(app: AppHandle) -> Result<Settings, String> {
    crate::logs::line("settings reset to defaults (Reset button)");
    let mut settings = Settings::default();
    crate::setup::localize_settings(&app, &mut settings);
    save_settings(app, settings.clone())?;
    Ok(settings)
}

/// Stop watching a game: drop it from `game_exes` and add it to the blacklist
/// so the fullscreen auto-learn won't silently re-add it next time it runs.
#[tauri::command]
pub fn remove_watched_game(app: AppHandle, exe: String) -> Result<Settings, String> {
    let mut settings = load_settings_inner(&app);
    let key = exe.to_lowercase();
    settings.game_exes.retain(|g| g.to_lowercase() != key);
    if !settings.game_blacklist.iter().any(|g| g.to_lowercase() == key) {
        settings.game_blacklist.push(exe);
    }
    save_settings(app, settings.clone())?;
    Ok(settings)
}

#[tauri::command]
pub fn save_settings(app: AppHandle, mut settings: Settings) -> Result<(), String> {
    settings.normalize_capture_apps();
    // Custom clip folders must also be readable through the asset protocol
    // (thumbnails, waveforms, video playback).
    let _ = app
        .asset_protocol_scope()
        .allow_directory(&settings.clips_dir, true);
    crate::apply_launch_at_login(&app, settings.launch_at_login);
    let path = settings_path(&app)?;
    let raw = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    // Write-then-rename so a crash mid-write can't leave settings.json
    // half-written (which would silently reset every setting on next boot).
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    // The UI keeps its own copy and saves it whole; the backend also changes
    // settings (auto-learned games, capture fallback). Broadcast every save
    // so the UI never writes back a stale copy over the backend's change.
    let _ = app.emit("settings-changed", &settings);
    Ok(())
}

#[derive(Serialize, Clone)]
pub struct ClipInfo {
    pub path: String,
    pub name: String,
    pub modified_ms: u64,
    pub size_bytes: u64,
}

#[tauri::command]
pub fn list_clips(dir: String) -> Result<Vec<ClipInfo>, String> {
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{dir}: {e}"))?;
    let mut clips: Vec<ClipInfo> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let ext = path.extension()?.to_str()?.to_lowercase();
            if ext != "mp4" && ext != "mkv" {
                return None;
            }
            // convert_for_preview's scratch file, renamed over the clip when done.
            if path.file_name()?.to_string_lossy().to_lowercase().ends_with(".converting.mp4") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let modified_ms = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            Some(ClipInfo {
                name: path.file_name()?.to_string_lossy().to_string(),
                path: path.to_string_lossy().replace('\\', "/"),
                modified_ms,
                size_bytes: meta.len(),
            })
        })
        .collect();
    clips.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    Ok(clips)
}

pub fn ffmpeg_available() -> bool {
    find_ffmpeg().is_some()
}

/// Quality-targeted (not fixed bitrate) settings, spelled per encoder.
fn h264_quality_args(encoder: &str) -> &'static [&'static str] {
    match encoder {
        "h264_nvenc" => &["-preset", "p5", "-rc", "vbr", "-cq", "21", "-b:v", "0"],
        "h264_qsv" => &["-preset", "veryfast", "-global_quality", "21"],
        "h264_amf" => &["-quality", "balanced", "-rc", "cqp", "-qp_i", "21", "-qp_p", "23"],
        _ => &["-preset", "veryfast", "-crf", "21"],
    }
}

/// Re-encode a clip's video to H.264 in place so the in-app player can
/// show it (HEVC recordings often load audio-only in the WebView). Every
/// audio track is copied untouched; the file keeps its date so the library
/// order doesn't change.
#[tauri::command]
pub async fn convert_for_preview(path: String) -> Result<(), String> {
    blocking(move || {
        let ffmpeg = find_ffmpeg().ok_or("ffmpeg is missing")?;
        let src = PathBuf::from(&path);
        let _processing = crate::processing::begin(&src, "Converting for preview");
        let modified = std::fs::metadata(&src).and_then(|m| m.modified()).ok();
        let tmp = src.with_extension("converting.mp4");
        let encoder = best_h264_encoder(&ffmpeg);
        let out = ffmpeg_cmd(&ffmpeg)
            .args(["-hide_banner", "-y", "-i"])
            .arg(&src)
            .args(["-map", "0:v:0", "-map", "0:a?", "-c:v", &encoder])
            .args(h264_quality_args(&encoder))
            .args(["-pix_fmt", "yuv420p", "-c:a", "copy", "-movflags", "+faststart"])
            .args(track_name_args(&track_roles(&ffmpeg, &path)))
            .arg(&tmp)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&tmp);
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("conversion failed: {}", err.lines().last().unwrap_or("")));
        }
        std::fs::rename(&tmp, &src).map_err(|e| e.to_string())?;
        if let (Some(t), Ok(f)) = (modified, std::fs::File::options().write(true).open(&src)) {
            let _ = f.set_modified(t);
        }
        crate::logs::line(&format!("converted for preview ({encoder}): {path}"));
        Ok(())
    })
    .await
}

/// The H.264 encoder exports and shares use, or None without ffmpeg.
/// Blocking (probes with test encodes the first time).
pub fn share_encoder() -> Option<String> {
    find_ffmpeg().map(|f| best_h264_encoder(&f))
}

/// Best available H264 encoder for this machine, probed once with a real
/// test encode: NVIDIA -> AMD -> Intel -> CPU fallback.
fn best_h264_encoder(ffmpeg: &PathBuf) -> String {
    static H264_ENCODER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H264_ENCODER
        .get_or_init(|| {
            for enc in ["h264_nvenc", "h264_amf", "h264_qsv", "libx264"] {
                let ok = ffmpeg_cmd(ffmpeg)
                    .args([
                        "-hide_banner",
                        "-f",
                        "lavfi",
                        "-i",
                        "nullsrc=s=256x256:d=0.2,format=nv12",
                        "-c:v",
                        enc,
                        "-frames:v",
                        "3",
                        "-f",
                        "null",
                    ])
                    .arg(if cfg!(windows) { "NUL" } else { "/dev/null" })
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false);
                if ok {
                    return enc.to_string();
                }
            }
            "libx264".into()
        })
        .clone()
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    // Every thumbnail/waveform/trim asks for ffmpeg; spawning `ffmpeg
    // -version` each time added a process launch per call. Cache hits only,
    // so an ffmpeg installed while the app runs is still picked up.
    static FOUND: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    if let Some(p) = FOUND.lock().ok().and_then(|f| f.clone()) {
        return Some(p);
    }
    let found = locate_ffmpeg();
    if let (Some(p), Ok(mut cache)) = (&found, FOUND.lock()) {
        *cache = Some(p.clone());
    }
    found
}

fn locate_ffmpeg() -> Option<PathBuf> {
    // PATH first, then winget's install location (PATH update needs re-login).
    if hidden_cmd("ffmpeg").arg("-version").output().is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    let packages = dirs_next(std::env::var("LOCALAPPDATA").ok()?)?;
    for entry in std::fs::read_dir(packages).ok()?.filter_map(|e| e.ok()) {
        if entry.file_name().to_string_lossy().starts_with("Gyan.FFmpeg") {
            if let Some(found) = walk_for_ffmpeg(&entry.path()).into_iter().next() {
                return Some(found);
            }
        }
    }
    None
}

fn dirs_next(local_appdata: String) -> Option<PathBuf> {
    let p = PathBuf::from(local_appdata).join("Microsoft\\WinGet\\Packages");
    p.exists().then_some(p)
}

fn walk_for_ffmpeg(root: &PathBuf) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().is_some_and(|n| n == "ffmpeg.exe") {
                    found.push(path);
                }
            }
        }
    }
    found
}

/// Move a clip to the Windows Recycle Bin (recoverable).
#[tauri::command]
pub fn delete_clip(app: AppHandle, path: String) -> Result<(), String> {
    trash::delete(&path).map_err(|e| e.to_string())?;
    remove_clip_leftovers(&app, &path);
    Ok(())
}

/// Single deletes retain sidecars and favorites so Undo restores the whole moment.
/// Return the exact Recycle Bin identity, including when older copies share its name.
#[derive(serde::Serialize, serde::Deserialize)]
struct RecycleReceipt {
    id: String,
    name: String,
}

fn recycled_name_matches(item: &trash::TrashItem, original: &std::path::Path) -> bool {
    original.file_name() == Some(item.name.as_os_str())
        || (original.file_stem() == Some(item.name.as_os_str())
            && original.extension().is_some()
            && original.extension() == std::path::Path::new(&item.id).extension())
}

fn restore_name(mut item: trash::TrashItem, receipt: &RecycleReceipt) -> Result<trash::TrashItem, String> {
    let name = std::path::Path::new(&receipt.name);
    if name.file_name() != Some(name.as_os_str()) || !recycled_name_matches(&item, name) {
        return Err("The original clip filename does not match the Recycle Bin item".into());
    }
    // trash uses Explorer display names, which can hide known extensions.
    // Both its collision check and MoveItem need the complete original name.
    item.name = receipt.name.clone().into();
    Ok(item)
}

#[tauri::command]
pub fn recycle_clip(path: String) -> Result<String, String> {
    let original = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
    let before = trash::os_limited::list().map_err(|e| e.to_string())?;
    trash::delete(&original).map_err(|e| e.to_string())?;
    let items = trash::os_limited::list().map_err(|e| format!("Clip is in the Recycle Bin, but Undo is unavailable: {e}"))?;
    items.into_iter()
        .find(|item| std::fs::canonicalize(&item.original_parent)
            .map(|parent| Some(parent.as_path()) == original.parent() && recycled_name_matches(item, &original))
            .unwrap_or(false) && !before.iter().any(|old| old.id == item.id))
        .ok_or_else(|| "Clip is in the Recycle Bin. Restore it there if Undo is unavailable.".to_string())
        .and_then(|item| serde_json::to_string(&RecycleReceipt {
            id: item.id.to_string_lossy().into_owned(),
            name: original.file_name().unwrap().to_string_lossy().into_owned(),
        }).map_err(|e| e.to_string()))
}

#[tauri::command]
pub fn restore_clip(id: String) -> Result<(), String> {
    let receipt: RecycleReceipt = serde_json::from_str(&id).map_err(|e| e.to_string())?;
    let item = trash::os_limited::list().map_err(|e| e.to_string())?
        .into_iter().find(|item| item.id == std::ffi::OsStr::new(&receipt.id))
        .ok_or_else(|| "The clip is no longer in the Recycle Bin".to_string())?;
    let item = restore_name(item, &receipt)?;
    trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
}

/// Everything a deleted clip leaves behind: cached thumbnail/waveforms/
/// filmstrip/markers in `.thumbs` (they pile up forever otherwise) and its
/// favorites entry. Shared by manual deletes and the storage cap.
fn remove_clip_leftovers(app: &AppHandle, path: &str) {
    if let Ok(mut favs) = load_favorites(app.clone()) {
        let before = favs.len();
        favs.retain(|f| f != path);
        if favs.len() != before {
            if let (Ok(raw), Ok(fp)) = (serde_json::to_string_pretty(&favs), favorites_path(app)) {
                let _ = std::fs::write(fp, raw);
            }
        }
    }
    let p = PathBuf::from(path);
    if let Some(dir) = p.parent() {
        let thumbs = dir.join(".thumbs");
        let stem = cache_key(&p);
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.jpg")));
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.wave.png")));
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.wavet.png")));
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.markers.json")));
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.match.json")));
        let _ = std::fs::remove_file(thumbs.join(format!("{stem}.strip.jpg")));
        if let Some(reel) = find_reel(&thumbs, &stem) {
            let _ = std::fs::remove_file(reel);
        }
        for i in 0..6 {
            let _ = std::fs::remove_file(track_file(&thumbs, &stem, i));
            let _ = std::fs::remove_file(thumbs.join(format!("{stem}.wave{i}.png")));
            let _ = std::fs::remove_file(thumbs.join(format!("{stem}.wavet{i}.png")));
        }
    }
}

#[derive(Serialize, Clone)]
pub struct BlackAnalysis {
    pub path: String,
    pub avg_luma: f64,
    pub is_black: bool,
}

/// Duration cache keyed by (path, mtime) — probing spawns a process, and
/// the library refreshes often while files rarely change.
static DURATION_CACHE: std::sync::Mutex<Option<std::collections::HashMap<String, (u64, f64)>>> =
    std::sync::Mutex::new(None);

fn clip_duration(ffmpeg: &PathBuf, path: &str) -> Result<f64, String> {
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    {
        let cache = DURATION_CACHE.lock().unwrap();
        if let Some(map) = cache.as_ref() {
            if let Some((cached_mtime, duration)) = map.get(path) {
                if *cached_mtime == mtime {
                    return Ok(*duration);
                }
            }
        }
    }
    let duration = probe_duration(ffmpeg, path)?;
    DURATION_CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(path.to_string(), (mtime, duration));
    Ok(duration)
}

/// Duration of a clip for callers outside this module (marker math).
/// Video frame rate of a clip (e.g. 30, 60), for frame-exact stepping.
#[tauri::command]
pub async fn clip_fps(input: String) -> Result<f64, String> {
    blocking(move || {
        let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
        let out = hidden_cmd(ffmpeg.with_file_name("ffprobe.exe"))
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=avg_frame_rate", "-of", "csv=p=0", &input])
            .output()
            .map_err(|e| e.to_string())?;
        parse_rate(String::from_utf8_lossy(&out.stdout).trim()).ok_or_else(|| "could not read frame rate".to_string())
    })
    .await
}

/// "30000/1001" or "60" → frames per second.
fn parse_rate(raw: &str) -> Option<f64> {
    let (n, d) = raw.split_once('/').unwrap_or((raw, "1"));
    let fps = n.trim().parse::<f64>().ok()? / d.trim().parse::<f64>().ok()?;
    (fps.is_finite() && fps > 1.0 && fps < 1000.0).then_some(fps)
}

pub fn probe_clip_duration(path: &str) -> Result<f64, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    clip_duration(&ffmpeg, path)
}

fn probe_duration(ffmpeg: &PathBuf, path: &str) -> Result<f64, String> {
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    let result = hidden_cmd(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
            path,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&result.stdout)
        .trim()
        .parse()
        .map_err(|_| "could not read duration".to_string())
}

/// Seek to 10 evenly spaced points, decode exactly one frame at each,
/// average the luma. Below 20/255 everywhere = black clip (no game hooked).
/// Input-side seeking means we never decode more than 10 frames total.
#[tauri::command]
pub async fn analyze_black(path: String) -> Result<BlackAnalysis, String> {
    blocking(move || analyze_black_blocking(path)).await
}

fn analyze_black_blocking(path: String) -> Result<BlackAnalysis, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let duration = clip_duration(&ffmpeg, &path)?;

    let mut lumas: Vec<f64> = Vec::with_capacity(10);
    for i in 0..10 {
        let t = duration * (i as f64 + 0.5) / 10.0;
        let result = ffmpeg_cmd(&ffmpeg)
            .args([
                "-hide_banner",
                "-ss",
                &format!("{t:.2}"),
                "-i",
                &path,
                "-frames:v",
                "1",
                "-vf",
                "signalstats,metadata=mode=print",
                "-an",
                "-f",
                "null",
            ])
            .arg(if cfg!(windows) { "NUL" } else { "/dev/null" })
            .output()
            .map_err(|e| e.to_string())?;
        let log = String::from_utf8_lossy(&result.stderr);
        if let Some(luma) = log
            .lines()
            .filter_map(|l| l.split("signalstats.YAVG=").nth(1))
            .filter_map(|v| v.trim().parse::<f64>().ok())
            .next()
        {
            lumas.push(luma);
        }
    }

    if lumas.is_empty() {
        return Err("no frames analyzed".into());
    }
    let avg = lumas.iter().sum::<f64>() / lumas.len() as f64;
    Ok(BlackAnalysis {
        path,
        avg_luma: avg,
        // every sampled frame dark, not just the average
        is_black: lumas.iter().all(|l| *l < 20.0),
    })
}

#[derive(Serialize, Clone)]
pub struct ThumbInfo {
    pub thumb: String,
    pub duration: f64,
}

/// Generate missing thumbnails for every clip in `dir`, into `dir/.thumbs`.
/// Returns clip path -> { thumbnail path, duration seconds }.
#[tauri::command]
pub async fn gen_thumbnails(dir: String) -> Result<std::collections::HashMap<String, ThumbInfo>, String> {
    blocking(move || gen_thumbnails_blocking(dir)).await
}

/// Durations survive restarts in `.thumbs/durations.json`: without it every
/// launch probed every clip again (one ffprobe process each).
fn load_duration_cache(thumbs_dir: &std::path::Path) {
    let mut cache = DURATION_CACHE.lock().unwrap();
    if cache.is_none() {
        *cache = Some(
            std::fs::read(thumbs_dir.join("durations.json"))
                .ok()
                .and_then(|raw| serde_json::from_slice(&raw).ok())
                .unwrap_or_default(),
        );
    }
}

fn save_duration_cache(thumbs_dir: &std::path::Path, clips: &[ClipInfo]) {
    let cache = DURATION_CACHE.lock().unwrap();
    let Some(map) = cache.as_ref() else { return };
    // Only this folder's clips: deleted ones drop out.
    let kept: std::collections::HashMap<&String, &(u64, f64)> =
        clips.iter().filter_map(|c| map.get_key_value(&c.path)).collect();
    if let Ok(raw) = serde_json::to_vec(&kept) {
        let _ = std::fs::write(thumbs_dir.join("durations.json"), raw);
    }
}

fn gen_thumbnails_blocking(dir: String) -> Result<std::collections::HashMap<String, ThumbInfo>, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let thumbs_dir = PathBuf::from(&dir).join(".thumbs");
    std::fs::create_dir_all(&thumbs_dir).map_err(|e| e.to_string())?;
    load_duration_cache(&thumbs_dir);

    // Per-clip work (duration probe + thumbnail render) runs in parallel
    // batches — a cold library of N clips costs ~N/8 probe round-trips
    // instead of N. Existing thumbnails and cached durations short-circuit,
    // so a warm refresh spawns almost nothing.
    let clips = list_clips(dir.clone())?;
    let mut map = std::collections::HashMap::new();
    let thumb_of = |clip: &ClipInfo| {
        thumbs_dir.join(format!(
            "{}.jpg",
            cache_key(&PathBuf::from(&clip.path))
        ))
    };
    // Warm clips (duration cached, thumbnail on disk) need no thread or process.
    let mut cold = Vec::new();
    {
        let cache = DURATION_CACHE.lock().unwrap();
        for clip in &clips {
            // Half-written: a thumbnail now would be blank (and kept) and
            // the probe would cache a wrong duration. The job's end refreshes.
            if crate::processing::is_processing(&clip.path) {
                continue;
            }
            let thumb = thumb_of(clip);
            let cached = cache.as_ref().and_then(|m| m.get(&clip.path)).filter(|(mtime, _)| {
                std::fs::metadata(&clip.path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|d| d.as_millis() as u64 == *mtime)
            });
            match cached {
                Some((_, duration)) if thumb.exists() => {
                    map.insert(clip.path.clone(), ThumbInfo { thumb: thumb.to_string_lossy().replace('\\', "/"), duration: *duration });
                }
                _ => cold.push(clip.clone()),
            }
        }
    }
    for batch in cold.chunks(8) {
        let handles: Vec<_> = batch
            .iter()
            .map(|clip| {
                let ffmpeg = ffmpeg.clone();
                let path = clip.path.clone();
                let thumb = thumbs_dir.join(format!(
                    "{}.jpg",
                    cache_key(&PathBuf::from(&clip.path))
                ));
                std::thread::spawn(move || {
                    let duration = clip_duration(&ffmpeg, &path).unwrap_or(0.0);
                    if !thumb.exists() {
                        let ok = ffmpeg_cmd(&ffmpeg)
                            .args([
                                "-hide_banner",
                                "-y",
                                "-ss",
                                &format!("{:.2}", duration / 2.0),
                                "-i",
                                &path,
                                "-frames:v",
                                "1",
                                "-vf",
                                "scale=320:-1",
                            ])
                            .arg(&thumb)
                            .output()
                            .map(|o| o.status.success())
                            .unwrap_or(false);
                        if !ok {
                            return None;
                        }
                    }
                    Some((
                        path,
                        ThumbInfo {
                            thumb: thumb.to_string_lossy().replace('\\', "/"),
                            duration,
                        },
                    ))
                })
            })
            .collect();
        for handle in handles {
            if let Ok(Some((path, info))) = handle.join() {
                map.insert(path, info);
            }
        }
    }
    if !cold.is_empty() {
        save_duration_cache(&thumbs_dir, &clips);
    }
    Ok(map)
}

/// Re-encode a clip to fit a size budget (Discord: 10MB free tier).
/// H264 for compatibility, hardware AMF encoder, size-targeted bitrate.
/// Number of audio streams in a media file.
fn audio_stream_count(ffmpeg: &PathBuf, path: &str) -> u32 {
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    hidden_cmd(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
            path,
        ])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count() as u32
        })
        .unwrap_or(1)
}

/// What each recording track holds, by its id (0 = mix ... 5 = other apps).
/// Clips name each audio stream after it, since empty tracks are skipped.
pub const TRACK_ROLES: [&str; 6] = ["mix", "game", "voice", "desktop", "mic", "other"];

fn roles_from_names(names: &[Option<String>]) -> Vec<String> {
    let role = |name: &str| {
        if TRACK_ROLES.contains(&name) {
            return Some(name.to_string());
        }
        // Clips from before the names: "ClipForge Audio 3" = track 3.
        let n: usize = name.strip_prefix("ClipForge Audio ")?.parse().ok()?;
        TRACK_ROLES.get(n.checked_sub(1)?).map(|r| r.to_string())
    };
    let named: Option<Vec<String>> = names.iter().map(|n| n.as_deref().and_then(role)).collect();
    if let Some(named) = named.filter(|n| !n.is_empty()) {
        return named;
    }
    // Unnamed: the fixed layouts older versions recorded.
    let positional: &[&str] = match names.len() {
        n if n >= 5 => &TRACK_ROLES[..n.min(6)],
        3 => &["mix", "desktop", "mic"],
        2 => &["mix", "mic"],
        _ => &["mix"],
    };
    (0..names.len()).map(|i| positional.get(i).unwrap_or(&"track").to_string()).collect()
}

/// Roles of a file's audio streams, in stream order.
pub fn track_roles(ffmpeg: &PathBuf, path: &str) -> Vec<String> {
    let ffprobe = ffmpeg.with_file_name("ffprobe.exe");
    let names: Vec<Option<String>> = hidden_cmd(ffprobe)
        .args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=index:stream_tags=name,title", "-of", "json", path])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v["streams"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let tags = &s["tags"];
            tags["name"].as_str().or(tags["title"].as_str()).map(String::from)
        })
        .collect();
    roles_from_names(&names)
}

/// ffmpeg drops the track names when it rewrites a file: re-apply them.
pub fn track_name_args(roles: &[String]) -> Vec<String> {
    roles.iter().enumerate().flat_map(|(i, r)| [format!("-metadata:s:a:{i}"), format!("title={r}")]).collect()
}

#[tauri::command]
pub async fn audio_track_roles(input: String) -> Result<Vec<String>, String> {
    blocking(move || {
        let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
        Ok(track_roles(&ffmpeg, &input))
    })
    .await
}

#[tauri::command]
pub async fn list_audio_tracks(input: String) -> Result<u32, String> {
    blocking(move || {
        let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
        Ok(audio_stream_count(&ffmpeg, &input))
    })
    .await
}

/// Tracks contain each other's sound: the mix holds everything, and desktop
/// holds the game, voice chat and other apps. Keeping both would play that
/// sound twice, so keep the specific tracks. `keep` holds stream indices.
fn drop_overlapping_tracks(keep: &mut Vec<(u32, f32)>, roles: &[String]) {
    let role = |t: u32| roles.get(t as usize).map(String::as_str).unwrap_or("");
    if keep.len() > 1 {
        keep.retain(|(t, _)| role(*t) != "mix");
    }
    if keep.iter().any(|(t, _)| matches!(role(*t), "game" | "voice" | "other")) {
        keep.retain(|(t, _)| role(*t) != "desktop");
    }
}

/// The audio half of the selection filter graph: each kept track at its
/// gain, several summed with amix (normalize=0 keeps the chosen levels).
/// A boost past 100% gets a limiter (auto-level off, so it only catches
/// peaks) so a quiet track turned up can't clip.
fn selection_audio_filter(keep: &[(u32, f32)]) -> String {
    let limit = if keep.iter().any(|(_, g)| *g > 1.0) { ",alimiter=limit=0.97:level=0" } else { "" };
    match keep.len() {
        0 => String::new(),
        1 => format!(";[0:a:{}]volume={:.2}{limit}[aout]", keep[0].0, keep[0].1),
        n => {
            let mut chains = String::new();
            for (idx, (t, g)) in keep.iter().enumerate() {
                chains.push_str(&format!(";[0:a:{t}]volume={g:.2}[ga{idx}]"));
            }
            let labels: String = (0..n).map(|i| format!("[ga{i}]")).collect();
            format!("{chains};{labels}amix=inputs={n}:normalize=0{limit}[aout]")
        }
    }
}

fn selection_audio_tracks(audio_tracks:Option<Vec<(u32,f32)>>,count:u32,roles:&[String])->Vec<(u32,f32)>{
    let default_audio = audio_tracks.is_none();
    let mut keep: Vec<(u32, f32)> = audio_tracks
        .unwrap_or_default()
        .into_iter()
        .filter(|(t, _)| *t < count)
        // The sliders stop at 200%.
        .map(|(t, g)| (t, if g.is_finite() { g.clamp(0.0, 2.0) } else { 1.0 }))
        .collect();
    keep.sort_by_key(|(t, _)| *t);
    keep.dedup_by_key(|(t, _)| *t);
    drop_overlapping_tracks(&mut keep, roles);
    if default_audio && keep.is_empty() && count > 0 {
        keep.push((0, 1.0));
    }
    keep
}

#[tauri::command]
pub async fn export_discord(
    app: AppHandle,
    input: String,
    target_mb: f64,
    start: f64,
    end: f64,
    // (track index, gain) pairs — gain 1.0 = unchanged, 0.5 = half, 2.0 = double.
    audio_tracks: Option<Vec<(u32, f32)>>,
) -> Result<String, String> {
    let input_path = PathBuf::from(&input);
    let stem = input_path.file_stem().ok_or("bad input path")?.to_string_lossy().into_owned();
    let output = reserve_output(input_path.with_file_name(format!("{stem}_discord.mp4")))?;
    let out = encode_selection(&app, &input, start, end, audio_tracks, target_mb, None, output, "export", None).await?;
    // Straight to Ctrl+V in Discord.
    let _ = copy_file_to_clipboard(&out);
    Ok(out)
}

/// Re-encode `start..end` of a clip to H.264 + AAC that fits `target_mb`,
/// with the chosen audio tracks mixed. `max_video_kbps` caps the bitrate
/// when the size budget is generous (share copies). Returns the output path.
#[allow(clippy::too_many_arguments)]
pub async fn encode_selection(
    app: &AppHandle,
    input: &str,
    start: f64,
    end: f64,
    audio_tracks: Option<Vec<(u32, f32)>>,
    target_mb: f64,
    max_video_kbps: Option<f64>,
    output: PathBuf,
    label: &'static str,
    out_height: Option<u32>,
) -> Result<String, String> {
    encode_selection_job(app,input,start,end,audio_tracks,target_mb,max_video_kbps,output,label,None,out_height).await
}
#[allow(clippy::too_many_arguments)]
pub async fn encode_selection_job(app:&AppHandle,input:&str,start:f64,end:f64,audio_tracks:Option<Vec<(u32,f32)>>,target_mb:f64,max_video_kbps:Option<f64>,output:PathBuf,label:&'static str,job:Option<crate::export_jobs::Control>,out_height:Option<u32>) -> Result<String,String> {
    if let Some(job)=&job { job.check()?; }
    let input = input.to_string();
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let full = clip_duration(&ffmpeg, &input)?;
    let (start, end) = if end > start {
        (start.max(0.0), end.min(full))
    } else {
        (0.0, full)
    };
    let duration = end - start;
    if duration <= 0.0 {
        return Err("could not read duration".into());
    }

    const AUDIO_KBPS: f64 = 96.0;
    /// Below this the picture turns to mush; better to say "trim it".
    const MIN_VIDEO_KBPS: f64 = 200.0;
    // 6% container overhead margin
    let total_kbits = target_mb * 8192.0 * 0.94;
    let roles = track_roles(&ffmpeg, &input);
    let count = roles.len() as u32;
    let audio_kbps = if count > 0 { AUDIO_KBPS } else { 0.0 };
    let video_kbps = total_kbits / duration - audio_kbps;
    let video_kbps = max_video_kbps.map_or(video_kbps, |cap| video_kbps.min(cap));
    if video_kbps < MIN_VIDEO_KBPS {
        let max_secs = (total_kbits / (MIN_VIDEO_KBPS + audio_kbps)).floor();
        return Err(format!(
            "{duration:.0}s is too long to fit {target_mb:.0} MB. Trim it to {max_secs:.0}s or less, or pick a bigger size."
        ));
    }

    // Tracks the user wants kept, each with its export gain (OBS layout:
    // 0=mix, 1=game, 2=vc, 3=desktop, 4=mic). Clamp to what the file actually
    // has — old clips are single-track — dedupe, fall back to the full mix.
    let keep=selection_audio_tracks(audio_tracks,count,&roles);

    // One filter graph does both the video scale and the audio: each kept
    // track gets its gain applied, then multiple get summed with amix
    // (normalize=0 keeps the chosen levels instead of re-normalizing).
    let audio_filter = selection_audio_filter(&keep);
    let encoder = best_h264_encoder(&ffmpeg);
    let target_bytes = (target_mb * 1024.0 * 1024.0) as u64;

    let encode = {
        let (ffmpeg, input, output, app) = (ffmpeg.clone(), input.clone(), output.clone(), app.clone());
        move |video_kbps: f64| -> Result<u64, String> {
            // Cap height at 720p when the bitrate is starved, else keep 1080p.
            // A fixed height (YouTube 1440p upscale) overrides that.
            let scale = match out_height {
                Some(h) => format!("scale=-2:{h}:flags=lanczos"),
                None if video_kbps < 2500.0 => "scale=-2:720".to_string(),
                None => "scale=-2:1080".to_string(),
            };
            let mut cmd = ffmpeg_cmd(&ffmpeg);
            cmd.args(["-hide_banner", "-y", "-nostats", "-progress", "pipe:1"])
                .args(["-ss", &format!("{start:.2}"), "-to", &format!("{end:.2}"), "-i", &input])
                .args(["-filter_complex", &format!("[0:v:0]{scale}[vout]{audio_filter}"), "-map", "[vout]"]);
            if !audio_filter.is_empty() {
                cmd.args(["-map", "[aout]", "-c:a", "aac", "-b:a", &format!("{AUDIO_KBPS:.0}k"), "-ac", "2"]);
            }
            cmd.args(["-c:v", &encoder, "-b:v", &format!("{video_kbps:.0}k")])
                .args(["-maxrate", &format!("{:.0}k", video_kbps * 1.2), "-bufsize", &format!("{:.0}k", video_kbps * 2.0)])
                .args(["-movflags", "+faststart"])
                .arg(&output);
            if let Some(job)=&job {
                run_command_with_control(cmd,duration,|pct|job.progress(&app,pct),Some(job.clone()))?;
            } else { run_ffmpeg_with_progress(&app, cmd, duration, label)?; }
            std::fs::metadata(&output).map(|m| m.len()).map_err(|e| e.to_string())
        }
    };

    // Hardware encoders don't hold a bitrate exactly; a file over the limit
    // is one Discord rejects. Re-encode once, scaled down by the overshoot.
    let out_bytes = tauri::async_runtime::spawn_blocking(move || {
        let size = encode(video_kbps)?;
        if size <= target_bytes {
            return Ok(size);
        }
        let retry = (video_kbps * target_bytes as f64 / size as f64 * 0.93).max(MIN_VIDEO_KBPS);
        encode(retry)
    })
    .await
    .map_err(|e| e.to_string())??;
    if out_bytes > target_bytes {
        return Err(format!(
            "The export came out at {:.1} MB, over {target_mb:.0} MB. Trim it shorter or pick a bigger size.",
            out_bytes as f64 / 1_048_576.0
        ));
    }
    let out=output.to_string_lossy().replace('\\', "/");
    crate::matchdata::copy_selection(&input,&out,start,end);
    Ok(out)
}

/// Render an audio waveform strip for the timeline, cached next to thumbs.
#[tauri::command]
pub async fn gen_waveform(input: String) -> Result<String, String> {
    blocking(move || gen_waveform_blocking(input)).await
}

fn gen_waveform_blocking(input: String) -> Result<String, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let input_path = PathBuf::from(&input);
    let dir = input_path.parent().ok_or("bad path")?.join(".thumbs");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = cache_key(&input_path);
    // ".wavet": teal renders; the older blue ".wave" files are dropped.
    let _ = std::fs::remove_file(dir.join(format!("{stem}.wave.png")));
    let out = dir.join(format!("{stem}.wavet.png"));
    if !out.exists() {
        let result = ffmpeg_cmd(&ffmpeg)
            .args([
                "-hide_banner",
                "-y",
                "-i",
                &input,
                "-filter_complex",
                "aformat=channel_layouts=mono,compand,showwavespic=s=1200x64:colors=#3fd2be",
                "-frames:v",
                "1",
            ])
            .arg(&out)
            .output()
            .map_err(|e| e.to_string())?;
        if !result.status.success() {
            return Err(String::from_utf8_lossy(&result.stderr).to_string());
        }
    }
    Ok(out.to_string_lossy().replace('\\', "/"))
}

/// Filmstrip reel for the editor's video lane, cached in `.thumbs`: one
/// frame per ~3 s (10 to 60 frames) tiled in a row, so the lane still shows
/// distinct footage when zoomed in. The frame count is in the filename
/// (`<clip>.reel24.jpg`), which the editor reads to slice the tiles.
#[tauri::command]
pub async fn gen_filmstrip(input: String) -> Result<String, String> {
    blocking(move || gen_filmstrip_blocking(input)).await
}

fn gen_filmstrip_blocking(input: String) -> Result<String, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let input_path = PathBuf::from(&input);
    let dir = input_path.parent().ok_or("bad path")?.join(".thumbs");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = cache_key(&input_path);
    if let Some(cached) = find_reel(&dir, &stem) {
        return Ok(cached.to_string_lossy().replace('\\', "/"));
    }
    let duration = clip_duration(&ffmpeg, &input)?;
    let frames = reel_frames(duration);
    let out = dir.join(format!("{stem}.reel{frames}.jpg"));
    let fps = frames as f64 / duration.max(0.5);
    let result = ffmpeg_cmd(&ffmpeg)
        .args([
            "-hide_banner",
            "-y",
            "-i",
            &input,
            "-vf",
            &format!("fps={fps:.6},scale=-2:92,tile={frames}x1"),
            "-frames:v",
            "1",
            "-q:v",
            "4",
        ])
        .arg(&out)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    Ok(out.to_string_lossy().replace('\\', "/"))
}

/// Audio tracks of a recording as small files of their own, for the match
/// view's mixer: `.thumbs/<key>.a<N>.m4a`, one per audio stream, stream-copied
/// (no re-encode) in one ffmpeg pass. Playing a track off the full recording
/// meant one more reader of a multi-GB video file per heard track, all
/// seeking alongside the video; these are a few MB each. Index = stream
/// order, as the video's own audio tracks.
#[tauri::command]
pub async fn extract_audio_tracks(input: String) -> Result<Vec<String>, String> {
    blocking(move || extract_audio_tracks_blocking(input)).await
}

/// Track files for `key`, stream 0 upward.
pub(crate) fn track_file(thumbs: &std::path::Path, key: &str, i: u32) -> PathBuf {
    thumbs.join(format!("{key}.a{i}.m4a"))
}

/// A cached track file is good while it is at least as new as its recording.
fn track_file_fresh(out: &std::path::Path, input: &std::path::Path) -> bool {
    let m = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (m(out), m(input)) {
        (Some(o), Some(i)) => o >= i && std::fs::metadata(out).map(|m| m.len() > 0).unwrap_or(false),
        _ => false,
    }
}

// One extraction at a time: a StrictMode remount or a second mixer open
// would otherwise race two ffmpeg writers onto the same files.
static EXTRACT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn extract_audio_tracks_blocking(input: String) -> Result<Vec<String>, String> {
    let _guard = EXTRACT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let input_path = PathBuf::from(&input);
    let dir = input_path.parent().ok_or("bad path")?.join(".thumbs");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let key = cache_key(&input_path);
    let count = audio_stream_count(&ffmpeg, &input);
    let outs: Vec<PathBuf> = (0..count).map(|i| track_file(&dir, &key, i)).collect();
    if outs.iter().all(|o| track_file_fresh(o, &input_path)) {
        return Ok(outs.iter().map(|o| o.to_string_lossy().replace('\\', "/")).collect());
    }
    // Write under temporary names, then rename: a half-written file must
    // never pass for a finished track.
    let parts: Vec<PathBuf> = (0..count).map(|i| dir.join(format!("{key}.a{i}.part.m4a"))).collect();
    let mut cmd = ffmpeg_cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i", &input]);
    for (i, part) in parts.iter().enumerate() {
        cmd.args(["-map", &format!("0:a:{i}"), "-c", "copy", "-vn", "-sn", "-dn", "-f", "mp4"]).arg(part);
    }
    let started = std::time::Instant::now();
    let result = cmd.output().map_err(|e| e.to_string())?;
    if !result.status.success() {
        for part in &parts { let _ = std::fs::remove_file(part); }
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_string());
    }
    for (part, out) in parts.iter().zip(&outs) {
        std::fs::rename(part, out).map_err(|e| e.to_string())?;
    }
    let bytes: u64 = outs.iter().filter_map(|o| std::fs::metadata(o).ok()).map(|m| m.len()).sum();
    crate::logs::line(&format!("player: extracted {count} audio tracks of {} in {:.1}s ({} MB)", input_path.file_name().unwrap_or_default().to_string_lossy(), started.elapsed().as_secs_f64(), bytes / 1_000_000));
    Ok(outs.iter().map(|o| o.to_string_lossy().replace('\\', "/")).collect())
}

/// Reel frames for a clip: one per ~3 s, at least 10, at most 60.
fn reel_frames(duration: f64) -> u32 {
    ((duration / 3.0).round() as u32).clamp(10, 60)
}

/// The cached reel for `stem` in `thumbs`, whatever its frame count.
fn find_reel(thumbs: &std::path::Path, stem: &str) -> Option<PathBuf> {
    let prefix = format!("{stem}.reel");
    std::fs::read_dir(thumbs).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(&prefix))
            .and_then(|rest| rest.strip_suffix(".jpg"))
            .is_some_and(|n| n.parse::<u32>().is_ok())
    })
}

#[derive(Serialize)]
pub struct TrackWave {
    pub track: u32,
    pub waveform: String,
}

/// One waveform image per audio stream, so the editor can show each track
/// (mix / game / voice / desktop / mic) stacked with its own keep-checkbox.
#[tauri::command]
pub async fn gen_waveforms(input: String) -> Result<Vec<TrackWave>, String> {
    blocking(move || gen_waveforms_blocking(input)).await
}

fn gen_waveforms_blocking(input: String) -> Result<Vec<TrackWave>, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let count = audio_stream_count(&ffmpeg, &input);
    let input_path = PathBuf::from(&input);
    let dir = input_path.parent().ok_or("bad path")?.join(".thumbs");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = cache_key(&input_path);

    // All missing tracks render concurrently — each is its own ffmpeg
    // process, so this cuts editor-open latency to the slowest single track
    // instead of the sum of all five.
    let jobs: Vec<(u32, PathBuf)> = (0..count)
        .map(|i| {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.wave{i}.png")));
            (i, dir.join(format!("{stem}.wavet{i}.png")))
        })
        .collect();
    let handles: Vec<_> = jobs
        .iter()
        .filter(|(_, wpath)| !wpath.exists())
        .map(|(i, wpath)| {
            let (i, wpath, ffmpeg, input) = (*i, wpath.clone(), ffmpeg.clone(), input.clone());
            std::thread::spawn(move || {
                // Per-track failure is non-fatal — a silent track just yields
                // a flat image, and we still want the rest of the tracks.
                let _ = ffmpeg_cmd(&ffmpeg)
                    .args([
                        "-hide_banner",
                        "-y",
                        "-i",
                        &input,
                        "-filter_complex",
                        &format!(
                            "[0:a:{i}]aformat=channel_layouts=mono,compand,showwavespic=s=1200x40:colors=#3fd2be"
                        ),
                        "-frames:v",
                        "1",
                    ])
                    .arg(&wpath)
                    .output();
            })
        })
        .collect();
    for handle in handles {
        let _ = handle.join();
    }

    let mut out = Vec::new();
    for (i, wpath) in jobs {
        if wpath.exists() {
            out.push(TrackWave {
                track: i,
                waveform: wpath.to_string_lossy().replace('\\', "/"),
            });
        }
    }
    Ok(out)
}

/// One montage entry: a clip plus the cut to take from it. `end <= start`
/// means "use the whole clip" (clips without a saved trim range).
#[derive(Deserialize)]
pub struct MontageSeg {
    pub path: String,
    pub start: f64,
    pub end: f64,
}

/// Concatenate clip segments into one montage video (normalized 1080p60, AV1
/// archive quality is overkill here — H264 for shareability). Each clip's
/// trim range is applied input-side (`-ss/-to` before `-i`), so only the
/// selected cut is decoded at all.
#[tauri::command]
pub async fn export_montage(app: AppHandle, inputs: Vec<MontageSeg>) -> Result<String, String> {
    export_montage_job(app,inputs,None,None).await
}
pub async fn export_montage_job(app:AppHandle,inputs:Vec<MontageSeg>,destination:Option<String>,job:Option<crate::export_jobs::Control>) -> Result<String,String> {
    if let Some(job)=&job { job.check()?; }
    if inputs.len() < 2 {
        return Err("select at least 2 clips".into());
    }
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let settings = load_settings_inner(&app);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Total output length for the progress percentage.
    let total_secs: f64 = inputs
        .iter()
        .map(|seg| {
            let full = clip_duration(&ffmpeg, &seg.path).unwrap_or(0.0);
            if seg.end > seg.start {
                (seg.end.min(full) - seg.start.max(0.0)).max(0.0)
            } else {
                full
            }
        })
        .sum();

    let mut cmd = ffmpeg_cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-y", "-nostats", "-progress", "pipe:1"]);
    for seg in &inputs {
        if let Some(job)=&job {job.check()?;}
        if seg.end > seg.start {
            cmd.args([
                "-ss",
                &format!("{:.2}", seg.start.max(0.0)),
                "-to",
                &format!("{:.2}", seg.end),
            ]);
        }
        cmd.args(["-i", &seg.path]);
    }
    let mut filter = String::new();
    for (i, seg) in inputs.iter().enumerate() {
        if let Some(job)=&job {job.check()?;}
        filter.push_str(&format!(
            "[{i}:v]scale=1920:1080:force_original_aspect_ratio=decrease,\
             pad=1920:1080:(ow-iw)/2:(oh-ih)/2,fps=60,setsar=1[v{i}];\
             "
        ));
        if audio_stream_count(&ffmpeg, &seg.path) > 0 {
            filter.push_str(&format!("[{i}:a:0]aresample=48000,aformat=channel_layouts=stereo[a{i}];"));
        } else {
            let full = clip_duration(&ffmpeg, &seg.path)?;
            let length = if seg.end > seg.start { (seg.end.min(full) - seg.start.max(0.0)).max(0.0) } else { full };
            filter.push_str(&format!("anullsrc=r=48000:cl=stereo,atrim=duration={length}[a{i}];"));
        }
    }
    for i in 0..inputs.len() {
        filter.push_str(&format!("[v{i}][a{i}]"));
    }
    filter.push_str(&format!("concat=n={}:v=1:a=1[outv][outa]", inputs.len()));

    // Same hardware encoder the Discord export uses — 3-5x faster than
    // CPU x264 on a long montage. Quality-targeted (not fixed bitrate) so
    // output size tracks the content; each encoder spells that differently.
    let encoder = best_h264_encoder(&ffmpeg);
    let quality_args = h264_quality_args(&encoder);
    cmd.args([
        "-filter_complex",
        &filter,
        "-map",
        "[outv]",
        "-map",
        "[outa]",
        "-c:v",
        &encoder,
    ]);
    cmd.args(quality_args);
    let output = reserve_output(PathBuf::from(destination.as_deref().unwrap_or(&settings.clips_dir)).join(format!("Montage_{stamp}.mp4")))?;
    cmd.args([
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "160k",
        "-movflags",
        "+faststart",
    ])
    .arg(&output);

    let app2 = app.clone();
    let result=tauri::async_runtime::spawn_blocking(move || {
        if let Some(job)=&job { run_command_with_control(cmd,total_secs,|pct|job.progress(&app2,pct),Some(job.clone())) }
        else { run_ffmpeg_with_progress(&app2, cmd, total_secs, "montage") }
    })
    .await
    .map_err(|e| e.to_string()).and_then(|r|r);
    if let Err(e)=result { let _=std::fs::remove_file(&output); return Err(e); }
    Ok(output.to_string_lossy().replace('\\', "/"))
}

/// Short looping GIF of the trim range, palette-optimized, on the clipboard
/// when done.
#[tauri::command]
pub async fn export_gif(input: String, start: f64, end: f64) -> Result<String, String> {
    blocking(move || export_gif_blocking(input, start, end)).await
}

fn export_gif_blocking(input: String, start: f64, end: f64) -> Result<String, String> {
    let duration = end - start;
    if duration <= 0.0 {
        return Err("set a trim range first".into());
    }
    if duration > 15.0 {
        return Err("GIF range too long — keep it under 15s".into());
    }
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let input_path = PathBuf::from(&input);
    let stem = input_path.file_stem().ok_or("bad path")?.to_string_lossy();
    let output = reserve_output(input_path.with_file_name(format!("{stem}_gif.gif")))?;

    let result = ffmpeg_cmd(&ffmpeg)
        .args([
            "-hide_banner",
            "-y",
            "-ss",
            &format!("{start:.2}"),
            "-to",
            &format!("{end:.2}"),
            "-i",
            &input,
            "-vf",
            "fps=15,scale=480:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse",
        ])
        .arg(&output)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    let out = output.to_string_lossy().replace('\\', "/");
    let _ = copy_file_to_clipboard(&out);
    Ok(out)
}

/// Grab the frame at `time` as a PNG and put it on the clipboard.
#[tauri::command]
pub async fn export_frame(input: String, time: f64) -> Result<String, String> {
    blocking(move || export_frame_blocking(input, time)).await
}

fn export_frame_blocking(input: String, time: f64) -> Result<String, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let input_path = PathBuf::from(&input);
    let stem = input_path.file_stem().ok_or("bad path")?.to_string_lossy();
    let output = reserve_output(input_path.with_file_name(format!("{stem}_frame_{}.png", time as u64)))?;

    let result = ffmpeg_cmd(&ffmpeg)
        .args([
            "-hide_banner",
            "-y",
            "-ss",
            &format!("{time:.3}"),
            "-i",
            &input,
            "-frames:v",
            "1",
        ])
        .arg(&output)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    let out = output.to_string_lossy().replace('\\', "/");
    let _ = copy_file_to_clipboard(&out);
    Ok(out)
}

/// Rename a clip on disk. Returns the new path.
#[tauri::command]
pub fn rename_clip(path: String, new_name: String) -> Result<String, String> {
    let clean: String = new_name
        .chars()
        .filter(|c| !r#"<>:"/\|?*"#.contains(*c))
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return Err("empty name".into());
    }
    let old = PathBuf::from(&path);
    let ext = old
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_else(|| "mp4".into());
    let target = old.with_file_name(format!("{clean}.{ext}"));
    if target.exists() {
        return Err("a clip with that name already exists".into());
    }
    let sidecars: Vec<_> = [
        (markers_path(&path),markers_path(&target.to_string_lossy())),
        (crate::matchdata::path(&path),crate::matchdata::path(&target.to_string_lossy())),
    ].into_iter().filter_map(|(a,b)|a.zip(b)).collect();
    if sidecars.iter().any(|(_,to)|to.exists()) { return Err("That name still has saved clip data. Choose another name so it stays recoverable.".into()); }
    std::fs::rename(&old, &target).map_err(|e| e.to_string())?;
    let mut moved: Vec<(PathBuf,PathBuf)>=Vec::new();
    for (from,to) in sidecars {
        if !from.exists() { continue; }
        if let Err(e)=std::fs::rename(&from,&to) {
            for (from,to) in moved.iter().rev() { let _=std::fs::rename(to,from); }
            let _=std::fs::rename(&target,&old);
            return Err(format!("Could not carry over clip data: {e}"));
        }
        moved.push((from,to));
    }
    Ok(target.to_string_lossy().replace('\\', "/"))
}

/// Put a file on the Windows clipboard as CF_HDROP, so Ctrl+V pastes the
/// file itself (Discord, Explorer, etc.).
pub fn copy_file_to_clipboard(path: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::DROPFILES;

    // CF_HDROP wants native separators and a double-NUL terminated list.
    let native = path.replace('/', "\\");
    let wide: Vec<u16> = native.encode_utf16().chain([0u16, 0u16]).collect();
    let header = std::mem::size_of::<DROPFILES>();
    let size = header + wide.len() * 2;

    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, size).map_err(|e| e.to_string())?;
        let ptr = GlobalLock(hglobal) as *mut u8;
        if ptr.is_null() {
            return Err("GlobalLock failed".into());
        }
        let drop_files = ptr as *mut DROPFILES;
        (*drop_files).pFiles = header as u32;
        (*drop_files).fWide = true.into();
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(header), wide.len() * 2);
        let _ = GlobalUnlock(hglobal);

        OpenClipboard(None).map_err(|e| e.to_string())?;
        let _ = EmptyClipboard();
        let result = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hglobal.0)));
        let _ = CloseClipboard();
        result.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Replace a clip with only its final `keep_last` seconds (lossless).
/// Used by the short-clip hotkey so quick moments don't cost 500MB.
pub async fn shorten_clip(path: &str, keep_last: f64) -> Result<(), String> {
    let path = path.to_string();
    blocking(move || shorten_clip_blocking(&path, keep_last)).await
}

fn shorten_clip_blocking(path: &str, keep_last: f64) -> Result<(), String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let duration = clip_duration(&ffmpeg, path)?;
    if duration <= keep_last + 1.0 {
        return Ok(()); // already short enough
    }
    let start = duration - keep_last;
    let tmp = PathBuf::from(path).with_extension("short.mp4");

    let result = ffmpeg_cmd(&ffmpeg)
        .args([
            "-hide_banner",
            "-y",
            "-ss",
            &format!("{start:.2}"),
            "-i",
            path,
            "-map",
            "0",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .args(track_name_args(&track_roles(&ffmpeg, path)))
        .arg(&tmp)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    std::fs::remove_file(path).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Lossless trim: stream copy, no re-encode. `start`/`end` in seconds.
#[tauri::command]
pub async fn trim_clip(input: String, start: f64, end: f64) -> Result<String, String> {
    blocking(move || trim_clip_blocking(input, start, end)).await
}

/// Keep the original replay and create a short sample for setup verification.
#[tauri::command]
pub async fn prepare_setup_sample(input: String) -> Result<String, String> {
    blocking(move || {
        let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found — finish installing it before testing.")?;
        let duration = clip_duration(&ffmpeg, &input)?;
        if !duration.is_finite() || duration <= 0.0 {
            return Err("The saved clip has no playable duration. Check OBS and try again.".into());
        }
        trim_clip_blocking(input, (duration - 10.0).max(0.0), duration)
    }).await
}

fn trim_clip_blocking(input: String, start: f64, end: f64) -> Result<String, String> {
    if end <= start {
        return Err("end must be after start".into());
    }
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found — install still running?")?;

    let input_path = PathBuf::from(&input);
    let stem = input_path
        .file_stem()
        .ok_or("bad input path")?
        .to_string_lossy();
    // Keep the source container: remuxing an mkv's streams (e.g. AV1) into
    // mp4 via stream copy can produce a file players choke on.
    let ext = input_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_lowercase();
    let output = reserve_output(input_path
        .with_file_name(format!("{stem}_trim_{}-{}.{ext}", start as u64, end as u64)))?;

    let names = track_name_args(&track_roles(&ffmpeg, &input));
    let mut cmd = ffmpeg_cmd(ffmpeg);
    cmd.args([
        "-y",
        "-ss",
        &start.to_string(),
        "-to",
        &end.to_string(),
        "-i",
        &input,
        "-map",
        "0",
        "-c",
        "copy",
    ]);
    cmd.args(names);
    if ext == "mp4" {
        // mp4-muxer-only option; mkv rejects it.
        cmd.args(["-movflags", "+faststart"]);
    }
    let result = cmd.arg(&output).output().map_err(|e| e.to_string())?;

    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    let out = output.to_string_lossy().replace('\\', "/");
    // Shift kill markers into the trimmed clip's own time base.
    let shifted: Vec<f64> = read_markers(&input)
        .into_iter()
        .map(|t| t - start)
        .filter(|t| *t >= 0.0 && *t <= end - start)
        .collect();
    if !shifted.is_empty() {
        write_markers(&out, &shifted);
    }
    crate::matchdata::copy_selection(&input,&out,start,end);
    Ok(out)
}
#[cfg(all(test, target_os = "windows"))]
mod recycle_tests {
    use super::{recycle_clip, restore_clip};

    #[test]
    fn recycled_display_names_can_hide_extensions_without_losing_the_original_name() {
        use std::ffi::OsString;
        use std::path::Path;
        let item = trash::TrashItem {
            id: OsString::from(r"C:\$Recycle.Bin\user\$R123.mp4"),
            name: OsString::from("moment"),
            original_parent: Path::new(r"C:\Clips").to_path_buf(),
            time_deleted: 0,
        };
        assert!(super::recycled_name_matches(&item, Path::new("moment.mp4")));
        assert!(!super::recycled_name_matches(&item, Path::new("moment.mkv")));
        assert!(!super::recycled_name_matches(&item, Path::new("other.mp4")));
        let receipt = super::RecycleReceipt { id: item.id.to_string_lossy().into_owned(), name: "moment.mp4".into() };
        let restored = super::restore_name(item, &receipt).unwrap();
        assert_eq!(restored.original_path(), Path::new(r"C:\Clips\moment.mp4"));
        let invalid = super::RecycleReceipt { id: receipt.id.clone(), name: r"..\other.mp4".into() };
        assert!(super::restore_name(restored, &invalid).is_err());
    }

    #[test]
    fn undo_restores_exact_clip_and_preserves_markers() {
        let folder = std::env::temp_dir().join(format!("clipforge-undo-test-{}", std::process::id()));
        std::fs::create_dir_all(folder.join(".thumbs")).unwrap();
        let clip = folder.join("moment.mp4");
        let markers = folder.join(".thumbs/moment.markers.json");
        std::fs::write(&clip, b"first recording").unwrap();
        std::fs::write(&markers, b"[1.2,3.4]").unwrap();
        let first = recycle_clip(clip.to_string_lossy().into_owned()).unwrap();
        assert!(!clip.exists());
        assert!(markers.exists());
        std::fs::write(&clip, b"second recording").unwrap();
        let second = recycle_clip(clip.to_string_lossy().into_owned()).unwrap();
        assert_ne!(first, second);
        restore_clip(second).unwrap();
        assert_eq!(std::fs::read(&clip).unwrap(), b"second recording");
        assert!(restore_clip(first.clone()).is_err(), "must not overwrite an existing clip");
        std::fs::remove_file(&clip).unwrap();
        restore_clip(first).unwrap();
        assert_eq!(std::fs::read(&clip).unwrap(), b"first recording");
        assert_eq!(std::fs::read(&markers).unwrap(), b"[1.2,3.4]");
        std::fs::remove_file(clip).unwrap();
        std::fs::remove_file(markers).unwrap();
        std::fs::remove_dir(folder.join(".thumbs")).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}

#[cfg(test)]
mod audit_regressions {
    use super::*;
    fn folder(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("clipforge-{label}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&p).unwrap(); p
    }
    #[test]
    fn exporting_twice_preserves_existing_bytes() {
        let root = folder("collision");
        let target = root.join("clip_trim_1-5.mp4");
        std::fs::write(&target, b"starred edit").unwrap();
        let a = reserve_output(target.clone()).unwrap();
        let b = reserve_output(target.clone()).unwrap();
        assert_ne!(a,b); assert_ne!(a,target);
        assert_eq!(std::fs::read(&target).unwrap(), b"starred edit");
        for p in [a,b,target] { std::fs::remove_file(p).unwrap(); }
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn containers_have_independent_sidecars_and_adopt_legacy_data() {
        let root = folder("sidecars");
        std::fs::create_dir(root.join(".thumbs")).unwrap();
        let mp4 = root.join("clip.mp4"); let mkv = root.join("clip.mkv");
        std::fs::write(&mp4, b"video").unwrap();
        let legacy = root.join(".thumbs/clip.markers.json");
        std::fs::write(&legacy,b"[1.5]").unwrap();
        assert_eq!(read_markers(&mp4.to_string_lossy()),vec![1.5]);
        assert!(!legacy.exists());
        std::fs::write(&mkv,b"other video").unwrap();
        write_markers(&mkv.to_string_lossy(), &[3.5]);
        let a = markers_path(&mp4.to_string_lossy()).unwrap();
        let b = markers_path(&mkv.to_string_lossy()).unwrap();
        assert_ne!(a,b);
        std::fs::remove_file(a).unwrap();
        assert_eq!(read_markers(&mkv.to_string_lossy()),vec![3.5]);
        for p in [mp4,mkv,b] { std::fs::remove_file(p).unwrap(); }
        std::fs::remove_dir(root.join(".thumbs")).unwrap(); std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn progress_reader_drains_stderr_before_stdout_finishes() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut cmd = hidden_cmd("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::Error.Write(('x' * 200000)); [Console]::Out.WriteLine('out_time_us=1000000')"]);
            let mut seen = Vec::new();
            let result = run_command_with_progress(cmd, 2.0, |pct| seen.push(pct));
            let _ = tx.send((result,seen));
        });
        let (result,seen) = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("child output deadlocked");
        result.unwrap(); assert_eq!(seen,vec![50.0]);
    }

    #[test]
    fn cancellation_stops_a_child_that_never_writes_progress(){
        use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
        let cancelled=Arc::new(AtomicBool::new(false));let flag=cancelled.clone();
        let trigger=std::thread::spawn(move||{std::thread::sleep(std::time::Duration::from_millis(300));flag.store(true,Ordering::Relaxed);});
        let mut cmd=hidden_cmd("powershell.exe");cmd.args(["-NoProfile","-NonInteractive","-Command","Start-Sleep -Seconds 30"]);
        let now=std::time::Instant::now();let result=run_command_with_control(cmd,30.0,|_|{},Some(crate::export_jobs::Control{id:"test-cancel".into(),cancelled}));
        trigger.join().unwrap();assert_eq!(result.unwrap_err(),"Export cancelled");assert!(now.elapsed()<std::time::Duration::from_secs(5));
    }

    #[test]
    fn explicit_silence_never_falls_back_to_the_mixed_track(){
        let roles=vec!["mix".into(),"game".into(),"mic".into()];
        assert!(selection_audio_tracks(Some(vec![]),3,&roles).is_empty());
        assert_eq!(selection_audio_tracks(None,3,&roles),vec![(0,1.0)]);
        assert_eq!(selection_audio_tracks(Some(vec![(0,1.0),(1,0.5),(1,0.5)]),3,&roles),vec![(1,0.5)]);
        assert_eq!(selection_audio_tracks(Some(vec![(1,9.0)]),3,&roles),vec![(1,2.0)]);
        assert_eq!(selection_audio_tracks(Some(vec![(1,f32::NAN)]),3,&roles),vec![(1,1.0)]);
    }

    #[test]
    fn selection_audio_filter_limits_only_boosts() {
        assert_eq!(selection_audio_filter(&[]), "");
        assert_eq!(selection_audio_filter(&[(1, 0.5)]), ";[0:a:1]volume=0.50[aout]");
        assert_eq!(selection_audio_filter(&[(1, 1.5)]), ";[0:a:1]volume=1.50,alimiter=limit=0.97:level=0[aout]");
        assert_eq!(
            selection_audio_filter(&[(1, 1.0), (4, 2.0)]),
            ";[0:a:1]volume=1.00[ga0];[0:a:4]volume=2.00[ga1];[ga0][ga1]amix=inputs=2:normalize=0,alimiter=limit=0.97:level=0[aout]"
        );
    }

}

#[cfg(test)]
mod track_files {
    use super::*;

    /// Real-file smoke test: CLIPFORGE_SMOKE_TRACKS=<recording> cargo test extract_real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn extract_real_recording_tracks() {
        let input = std::env::var("CLIPFORGE_SMOKE_TRACKS").expect("set CLIPFORGE_SMOKE_TRACKS");
        let t = std::time::Instant::now();
        let out = extract_audio_tracks_blocking(input.clone()).expect("extract");
        let first = t.elapsed();
        let ffmpeg = find_ffmpeg().unwrap();
        assert_eq!(out.len() as u32, audio_stream_count(&ffmpeg, &input));
        for o in &out {
            let len = std::fs::metadata(o).unwrap().len();
            assert!(len > 0, "{o} empty");
            assert_eq!(audio_stream_count(&ffmpeg, o), 1, "{o}");
            println!("{o}: {} KB", len / 1024);
        }
        let t = std::time::Instant::now();
        assert_eq!(extract_audio_tracks_blocking(input).unwrap(), out);
        println!("first {:.1}s, cached {:.3}s", first.as_secs_f64(), t.elapsed().as_secs_f64());
    }
}
