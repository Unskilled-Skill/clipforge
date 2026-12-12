//! Hunger match detection, so a Hunger session holds the expeditions rather
//! than the whole time the game is open (title screen, the Chateau lobby,
//! queues).
//!
//! Hunger is an Unreal shipping build: it writes no log, its window title
//! never changes, and the Chateau lobby is a multiplayer server just like an
//! expedition, so neither files nor network sockets tell the two apart. The
//! transition screens do, so like the Valorant kill reader (screenkills.rs)
//! we look at a patch of the screen through Desktop Duplication twice a
//! second. Nothing touches the game process.
//!
//! - Start: the loading screen ("NOW ENTERING" over the map name, bottom
//!   left). The same screen leads back to the lobby ("NOW ENTERING THE
//!   CHATEAU"), so the name is compared with the Chateau's: any other name is
//!   an expedition, which keeps unseen maps working.
//! - End: the "EXTRACTION COMPLETE" / "MORS VINCIT OMNIA" banner (two thin
//!   light rules across a darkened screen, the same layout for both), or the
//!   Chateau loading screen when a match is left without a banner.
//!
//! - After the end banner the post-game "Chronology of Events" strip is read
//!   (chronology.rs) and its kills, downs and revives are placed on the
//!   expedition's recording once it is saved.
//!
//! Text is matched as a column profile (which columns hold any bright
//! pixel), so it doesn't depend on the exact font rendering. Calibrated on a
//! 5.3 h 1080p session (2026-12-05 17-36-27, Sombre Forest and Jacques
//! Bridge): every loading screen and banner found, nothing else within a wide
//! margin, 10 of 10 expeditions gated. If nothing is ever recognised (other
//! UI scale or language), Hunger falls back to whole-session recording.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

pub const HUNGER_EXE: &str = "hunger-win64-shipping.exe";

/// Gate Hunger sessions on detected expeditions; off = whole-session
/// recording.
const ENABLED: bool = true;

/// Time between looks while Hunger is focused. Loading screens last a few
/// seconds; two looks in a row are needed.
const SAMPLE_MS: u64 = 500;

// ---- Regions (1080p reference) ----------------------------------------

/// "NOW ENTERING" label: left x, top as distance from the bottom, rows.
const LABEL: (f32, f32, f32) = (55.0, 130.0, 21.0);
/// Map name under it.
const NAME: (f32, f32, f32) = (55.0, 106.0, 35.0);
/// Column profiles at 1080p as (first column, width) runs of ink, taken from
/// the Chateau loading screen: the label (161 columns) and "THE CHATEAU"
/// (426 columns).
const LABEL_INK: (usize, &[(usize, usize)]) = (
    161,
    &[(7, 8), (20, 2), (23, 5), (32, 9), (42, 2), (56, 8), (70, 8), (83, 7), (95, 8), (109, 6), (120, 3), (130, 3), (134, 4), (143, 7)],
);
const CHATEAU_INK: (usize, &[(usize, usize)]) = (
    426,
    &[(6, 22), (40, 24), (78, 17), (126, 19), (158, 24), (194, 20), (224, 22), (259, 17), (287, 20), (317, 26)],
);
/// End banner rules: rows relative to the screen centre, and half the width
/// checked around the centre.
const BANNER_RULES: (f32, f32) = (-138.0, -23.0);
const BANNER_HALF: f32 = 400.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Regions {
    /// Grab rectangle in the client area (x, y, w, h).
    pub grab: (u32, u32, u32, u32),
    /// Label and name top-left, banner centre column and centre row, inside
    /// the grab; and the UI scale.
    pub label: (f32, f32),
    pub name: (f32, f32),
    pub centre: (f32, f32),
    pub scale: f32,
}

/// Where the patches sit in a `w`x`h` client area (UI scales with height,
/// as Unreal's DPI curve does for 16:9 and wider).
pub fn regions(w: u32, h: u32) -> Option<Regions> {
    if w < 1024 || h < 576 {
        return None;
    }
    let s = h as f32 / 1080.0;
    let (wf, hf) = (w as f32, h as f32);
    let label = (LABEL.0 * s, hf - LABEL.1 * s);
    let name = (NAME.0 * s, hf - NAME.1 * s);
    let centre = (wf / 2.0, hf / 2.0);
    let x0 = label.0.floor().max(0.0);
    let y0 = (centre.1 + (BANNER_RULES.0 - 10.0) * s).floor().max(0.0);
    let x1 = (centre.0 + (BANNER_HALF + 2.0) * s).ceil().min(wf);
    let y1 = (name.1 + NAME.2 * s).ceil().min(hf);
    Some(Regions {
        grab: (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32),
        label: (label.0 - x0, label.1 - y0),
        name: (name.0 - x0, name.1 - y0),
        centre: (centre.0 - x0, centre.1 - y0),
        scale: s,
    })
}

// ---- Frame analysis -----------------------------------------------------

/// What one look at the screen showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// Loading screen into a map other than the Chateau.
    Expedition,
    /// Loading screen back to the Chateau lobby.
    Chateau,
    /// Extraction or death banner.
    End,
    /// Anything else.
    Other,
}

/// Image view, BGRA or (tests) gray as BGRA.
pub struct Image<'a> {
    pub px: &'a [u8],
    pub w: usize,
    pub h: usize,
}

impl Image<'_> {
    pub(crate) fn luma(&self, x: f32, y: f32) -> Option<i16> {
        let (x, y) = (x.round(), y.round());
        if x < 0.0 || y < 0.0 || x as usize >= self.w || y as usize >= self.h {
            return None;
        }
        let i = (y as usize * self.w + x as usize) * 4;
        let (b, g, r) = (self.px[i] as i32, self.px[i + 1] as i32, self.px[i + 2] as i32);
        Some(((29 * b + 150 * g + 77 * r) >> 8) as i16)
    }
}

/// Bright text pixel.
const INK: i16 = 120;

/// Intersection over union between the ink columns of a text band at
/// `origin` (`rows` tall) and a template.
fn ink_match(img: &Image, origin: (f32, f32), s: f32, rows: f32, template: (usize, &[(usize, usize)])) -> f32 {
    let (cols, runs) = template;
    let (mut both, mut either) = (0, 0);
    for c in 0..cols {
        let want = runs.iter().any(|&(a, n)| c >= a && c < a + n);
        let x = origin.0 + c as f32 * s;
        let mut r = 0.0;
        let mut ink = false;
        while r < rows && !ink {
            ink = img.luma(x, origin.1 + r * s).is_some_and(|l| l > INK);
            r += 1.0;
        }
        both += (want && ink) as u32;
        either += (want || ink) as u32;
    }
    if either == 0 { 0.0 } else { both as f32 / either as f32 }
}

/// Share of the banner's columns where `row` (reference px from the centre)
/// is a thin light line: its brightest pixel within 2 px is clearly above
/// the rows 9 px above and below.
fn rule(img: &Image, centre: (f32, f32), s: f32, row: f32) -> f32 {
    let (mut hits, mut total) = (0, 0);
    let y = centre.1 + row * s;
    let mut c = -BANNER_HALF;
    while c <= BANNER_HALF {
        let x = centre.0 + c * s;
        let on = (-2..=2).filter_map(|d| img.luma(x, y + d as f32)).max();
        let off = [-9.0, 9.0].iter().filter_map(|d| img.luma(x, y + d * s)).max();
        if let (Some(on), Some(off)) = (on, off) {
            total += 1;
            hits += (on - off > 15) as u32;
        }
        c += 4.0;
    }
    if total == 0 { 0.0 } else { hits as f32 / total as f32 }
}

/// The banner darkens the screen behind it.
fn dark_behind_banner(img: &Image, centre: (f32, f32), s: f32) -> bool {
    [BANNER_RULES.0 - 9.0, BANNER_RULES.1 + 9.0].iter().all(|row| {
        let y = centre.1 + row * s;
        let (mut sum, mut n) = (0i32, 0i32);
        let mut c = -BANNER_HALF;
        while c <= BANNER_HALF {
            if let Some(l) = img.luma(centre.0 + c * s, y) {
                sum += l as i32;
                n += 1;
            }
            c += 4.0;
        }
        n > 0 && sum / n < 60
    })
}

/// Calibrated: loading screens 0.71-1.0 vs at most 0.51 elsewhere; the
/// Chateau name 1.0 vs at most 0.39 for other maps; banner rules 0.84-1.0
/// vs at most 0.51.
const LABEL_ON: f32 = 0.65;
const CHATEAU_ON: f32 = 0.7;
const RULE_ON: f32 = 0.7;

pub fn classify(img: &Image, r: &Regions) -> Seen {
    let s = r.scale;
    if ink_match(img, r.label, s, LABEL.2, LABEL_INK) >= LABEL_ON {
        if ink_match(img, r.name, s, NAME.2, CHATEAU_INK) >= CHATEAU_ON {
            Seen::Chateau
        } else {
            Seen::Expedition
        }
    } else if rule(img, r.centre, s, BANNER_RULES.0) >= RULE_ON
        && rule(img, r.centre, s, BANNER_RULES.1) >= RULE_ON
        && dark_behind_banner(img, r.centre, s)
    {
        Seen::End
    } else {
        Seen::Other
    }
}

// ---- Match gate ---------------------------------------------------------

/// Looks in a row that start or end a match (one stray frame does neither).
const ENTER_LOOKS: u32 = 2;
const EXIT_LOOKS: u32 = 2;
/// Safety stop if the end is missed (longest seen: 39 min).
const MAX_MATCH: Duration = Duration::from_secs(90 * 60);
/// Focused time without ever recognising a screen before giving up on
/// detection and recording the whole run, as for other games.
const FALLBACK_AFTER: Duration = Duration::from_secs(20 * 60);

#[derive(Debug)]
pub struct Gate {
    started: Option<Instant>,
    enter_run: u32,
    exit_run: u32,
    /// A screen recognised at least once this game run: detection works.
    recognised: bool,
    /// Focused time spent looking without recognising anything.
    blind: Duration,
    last_look: Option<Instant>,
}

impl Gate {
    pub const fn new() -> Gate {
        Gate { started: None, enter_run: 0, exit_run: 0, recognised: false, blind: Duration::ZERO, last_look: None }
    }

    /// Feed one look. Returns Some(true/false) when the match state flips.
    pub fn look(&mut self, seen: Seen, now: Instant) -> Option<bool> {
        let gap = self.last_look.map(|t| now.saturating_duration_since(t)).unwrap_or_default();
        self.last_look = Some(now);
        if !self.recognised {
            if seen == Seen::Other {
                // Looks are ~0.5 s apart; a long gap was time unfocused.
                self.blind += gap.min(Duration::from_secs(5));
            } else {
                self.recognised = true;
            }
        }
        self.enter_run = if seen == Seen::Expedition { self.enter_run + 1 } else { 0 };
        self.exit_run = if matches!(seen, Seen::End | Seen::Chateau) { self.exit_run + 1 } else { 0 };
        match self.started {
            None if self.enter_run >= ENTER_LOOKS => {
                self.started = Some(now);
                Some(true)
            }
            Some(t) if self.exit_run >= EXIT_LOOKS || now.saturating_duration_since(t) >= MAX_MATCH => {
                self.started = None;
                Some(false)
            }
            _ => None,
        }
    }

    pub fn in_match(&self) -> bool {
        self.started.is_some()
    }

    /// Whether a session should be recording now.
    pub fn wants_recording(&self) -> bool {
        self.in_match() || self.fallback()
    }

    pub fn fallback(&self) -> bool {
        !self.recognised && self.blind >= FALLBACK_AFTER
    }
}

static GATE: Mutex<Gate> = Mutex::new(Gate::new());
/// The detector thread runs (else: fall back to recording). Set when the
/// thread starts, not on its first look at Hunger: in between, a session
/// started by the replay buffer would record ~3 s of menu (seen live).
static DETECTOR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Session gate for `game`: other games always record; Hunger records
/// only during expeditions, or whole when detection can't work.
pub fn wants_recording(game: &str) -> bool {
    if !ENABLED || !game.eq_ignore_ascii_case(HUNGER_EXE) {
        return true;
    }
    if !DETECTOR.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    GATE.lock().map(|g| g.wants_recording()).unwrap_or(true)
}

// ---- Post-game chronology ----------------------------------------------

/// How long after the end banner the Chronology may still be read.
const POST_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Strip and recording must pair up within this long, or are dropped.
const PAIR_WITHIN: Duration = Duration::from_secs(30 * 60);
/// The banner may show this long after the recording's measured end.
const BANNER_SLACK: Duration = Duration::from_secs(15);

/// Reading the strip after an expedition.
struct Post {
    banner: Instant,
    until: Instant,
    chronicle: crate::chronology::Chronicle,
    /// The last look, and how many strip frames were saved for diagnosis.
    last_look: Vec<crate::chronology::Event>,
    dumped: u32,
}

impl Post {
    fn new(banner: Instant, until: Instant) -> Self {
        // Only the latest expedition's strip frames are kept.
        if let Some(dir) = strip_dir() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        Post { banner, until, chronicle: Default::default(), last_look: Vec::new(), dumped: 0 }
    }
}

/// Frames of the latest Chronology strip, saved each time the look changes so
/// a misread or skipped slot can be replayed against `chronology::read`.
const STRIP_DUMPS: u32 = 300;

fn strip_dir() -> Option<std::path::PathBuf> {
    crate::logs::dir().map(|d| d.join("hunger-chronology"))
}

/// Save the strip's rows of a post-game grab (`img` starts at client row
/// `y0`) as `NNN_<ms after banner>_y<first row>_s<scale>.png`.
fn dump_strip(p: &mut Post, img: &Image, scale: f32, y0: u32) {
    if p.dumped >= STRIP_DUMPS {
        return;
    }
    let Some(dir) = strip_dir() else { return };
    let top = ((crate::chronology::BAND.0 * scale).floor() as u32).max(y0);
    let bottom = (((crate::chronology::BAND.1 * scale).ceil() as u32).min(y0 + img.h as u32)).max(top);
    let (w, rows) = (img.w, (bottom - top) as usize);
    let mut rgb = Vec::with_capacity(w * rows * 3);
    for y in (top - y0) as usize..(bottom - y0) as usize {
        for px in img.px[y * w * 4..(y + 1) * w * 4].chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    let name = format!("{:03}_{}ms_y{top}_s{scale:.3}.png", p.dumped, p.banner.elapsed().as_millis());
    p.dumped += 1;
    let write = || -> Result<(), String> {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = std::fs::File::create(dir.join(name)).map_err(|e| e.to_string())?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, rows as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().and_then(|mut wr| wr.write_image_data(&rgb)).map_err(|e| e.to_string())
    };
    if let Err(e) = write() {
        crate::logs::line(&format!("hunger: couldn't save a chronology frame: {e}"));
        p.dumped = STRIP_DUMPS;
    }
}

/// A strip read, or a recording saved, waiting for the other.
struct Strip {
    banner: Instant,
    events: Vec<crate::chronology::Event>,
}
struct Saved {
    clip: String,
    game: String,
    start: Instant,
    duration: f64,
}
static PENDING: Mutex<(Vec<(Instant, Strip)>, Vec<(Instant, Saved)>)> = Mutex::new((Vec::new(), Vec::new()));

/// session.rs: an expedition recording was saved. Its chronology is placed
/// on it when read (now, if it already was).
pub fn session_saved(app: &AppHandle, clip: &str, game: &str, start: Instant, duration: f64) {
    if !game.eq_ignore_ascii_case(HUNGER_EXE) {
        return;
    }
    PENDING.lock().unwrap().1.push((Instant::now(), Saved { clip: clip.to_string(), game: game.to_string(), start, duration }));
    pair(app);
}

fn strip_read(app: &AppHandle, strip: Strip) {
    PENDING.lock().unwrap().0.push((Instant::now(), strip));
    pair(app);
}

fn pair(app: &AppHandle) {
    let mut pending = PENDING.lock().unwrap();
    let (strips, saved) = &mut *pending;
    strips.retain(|(at, _)| at.elapsed() < PAIR_WITHIN);
    saved.retain(|(at, _)| at.elapsed() < PAIR_WITHIN);
    while let Some((i, j)) = strips.iter().enumerate().find_map(|(i, (_, strip))| {
        saved
            .iter()
            .position(|(_, s)| strip.banner >= s.start && strip.banner <= s.start + Duration::from_secs_f64(s.duration) + BANNER_SLACK)
            .map(|j| (i, j))
    }) {
        let (_, strip) = strips.remove(i);
        let (_, rec) = saved.remove(j);
        let app = app.clone();
        std::thread::spawn(move || place(&app, &rec, &strip));
    }
}

/// Write the strip's kills into the recording's markers and its clock,
/// downs and revives into its match data.
fn place(app: &AppHandle, rec: &Saved, strip: &Strip) {
    use crate::matchdata::{MatchInfo, RecordedMatch, RecordingMetadata};
    let banner = strip.banner.saturating_duration_since(rec.start).as_secs_f64();
    let Some(placed) = crate::chronology::place(&strip.events, banner, rec.duration) else {
        crate::logs::line("hunger: chronology read without its extraction or death; not placed");
        return;
    };
    add_markers(&rec.clip, &placed.kills);

    let unix = |at: f64| {
        let start = std::time::SystemTime::now() - rec.start.elapsed();
        start.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64() + at
    };
    let clock_start = unix(placed.clock_zero);
    let mut data = crate::matchdata::read(&rec.clip).filter(|d| d.matches.len() == 1).unwrap_or_else(|| RecordingMetadata {
        version: 1,
        is_session: true,
        matches: vec![RecordedMatch {
            start: 0.0,
            end: rec.duration,
            info: MatchInfo { id: format!("hunger-{}", clock_start as u64), game: rec.game.clone(), source: "hunger-chronology".into(), ..Default::default() },
        }],
        rounds: Vec::new(),
    });
    fill_info(&mut data.matches[0].info, clock_start, &placed);
    if let Some(path) = crate::matchdata::path(&rec.clip) {
        if let Err(e) = crate::matchdata::write_json(&path, &data) {
            crate::logs::line(&format!("hunger: couldn't save chronology match data: {e}"));
        }
    }
    crate::logs::line(&format!(
        "hunger: chronology placed: {} kills ({} players), {} enemies downed, {} deaths, {} revives",
        placed.kills.len(),
        placed.player_kills.len(),
        placed.downs.len(),
        placed.deaths.len(),
        placed.revives.len()
    ));
    use tauri::Emitter;
    let _ = app.emit("clips-changed", ());
    let _ = app.emit("match-metadata-changed", ());
}

/// Merge kills (recording seconds) into a clip's markers.
fn add_markers(clip: &str, kills: &[f64]) {
    let mut markers = crate::clips::read_markers(clip);
    for &k in kills {
        if !markers.iter().any(|m| (m - k).abs() < 0.5) {
            markers.push(k);
        }
    }
    markers.sort_by(f64::total_cmp);
    crate::clips::write_markers(clip, &markers);
}

/// A placed chronology's clock, result and player stats on its match.
fn fill_info(info: &mut crate::matchdata::MatchInfo, clock_start: f64, placed: &crate::chronology::Placed) {
    info.clock_start = Some(clock_start);
    info.result = Some(if placed.extracted { "won" } else { "lost" }.into());
    let stats = info.player_stats.get_or_insert_with(Default::default);
    stats.kills = Some(placed.player_kills.len() as u32);
    stats.player_kills_at = placed.player_kills.clone();
    // Hearts are enemies the player downed, not the player's own downs.
    stats.deaths = Some(placed.deaths.len() as u32);
    stats.deaths_at = placed.deaths.clone();
    stats.revives_at = placed.revives.clone();
    stats.finalized = true;
}

fn finish_post(app: &AppHandle, post: Option<Post>) {
    let Some(post) = post else { return };
    if post.chronicle.is_empty() {
        crate::logs::line("hunger: no chronology seen after the expedition");
        return;
    }
    let events = post.chronicle.events();
    let list: Vec<String> = events.iter().map(|e| format!("{}:{:02} {:?}", e.t / 60, e.t % 60, e.kind)).collect();
    crate::logs::line(&format!("hunger: chronology read: {} events: {}", events.len(), list.join(", ")));
    strip_read(app, Strip { banner: post.banner, events });
}

// ---- Loop -----------------------------------------------------------------

/// The focused Hunger window's client rectangle on the virtual desktop.
fn hunger_client() -> Option<(windows::Win32::Graphics::Gdi::HMONITOR, i32, i32, u32, u32)> {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow};

    if !crate::fullscreen::foreground_exe().is_some_and(|e| e.eq_ignore_ascii_case(HUNGER_EXE)) {
        return None;
    }
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client).ok()?;
        let mut origin = POINT::default();
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        Some((monitor, origin.x, origin.y, client.right as u32, client.bottom as u32))
    }
}

/// While Hunger runs, look at the screen twice a second and keep `GATE` up to
/// date; session.rs asks `wants_recording`.
pub fn run(app: AppHandle) {
    DETECTOR.store(true, std::sync::atomic::Ordering::Relaxed);
    std::thread::spawn(move || {
        use crate::screenkills::capture::{Capture, Grab};
        let mut capture: Option<Capture> = None;
        let mut running = false;
        let mut last: Option<Seen> = None;
        // First look at the current end banner; the strip being read.
        let mut first_end: Option<Instant> = None;
        let mut post: Option<Post> = None;
        loop {
            std::thread::sleep(Duration::from_millis(SAMPLE_MS));
            let game = app.state::<crate::obs::CurrentGame>().0.lock().ok().and_then(|g| g.clone());
            let hunger = ENABLED && game.is_some_and(|g| g.eq_ignore_ascii_case(HUNGER_EXE));
            if !hunger {
                if running {
                    running = false;
                    capture = None;
                    *GATE.lock().unwrap() = Gate::new();
                    last = None;
                }
                finish_post(&app, post.take());
                continue;
            }
            if !running {
                running = true;
                *GATE.lock().unwrap() = Gate::new();
                crate::logs::line("hunger: watching for expedition loading screens");
            }
            let Some((monitor, cx, cy, w, h)) = hunger_client() else {
                last = None;
                continue;
            };
            let Some(r) = regions(w, h) else { continue };
            if capture.as_ref().is_none_or(|c| c.monitor != monitor) {
                capture = Capture::open(monitor);
            }
            let Some(cap) = capture.as_mut() else { continue };
            // After an expedition the grab widens to the chronology strip:
            // the full width, from the strip's rows down.
            let (mut gx, mut gy, mut gw, mut gh) = r.grab;
            let mut looks = r;
            if post.is_some() {
                let band = ((crate::chronology::BAND.0 * r.scale).floor() as u32, (crate::chronology::BAND.1 * r.scale).ceil() as u32);
                let (top, bottom) = (gy.min(band.0), (gy + gh).max(band.1).min(h));
                let (dx, dy) = (gx as f32, (gy - top) as f32);
                looks.label = (r.label.0 + dx, r.label.1 + dy);
                looks.name = (r.name.0 + dx, r.name.1 + dy);
                looks.centre = (r.centre.0 + dx, r.centre.1 + dy);
                (gx, gy, gw, gh) = (0, top, w, bottom - top);
            }
            let (x, y) = (cx + gx as i32 - cap.bounds.left, cy + gy as i32 - cap.bounds.top);
            let (ow, oh) = (cap.bounds.right - cap.bounds.left, cap.bounds.bottom - cap.bounds.top);
            if x < 0 || y < 0 || x + gw as i32 > ow || y + gh as i32 > oh {
                continue;
            }
            let seen = match cap.grab_rect(x as u32, y as u32, gw, gh) {
                Grab::Frame(px) => {
                    let img = Image { px: &px, w: gw as usize, h: gh as usize };
                    if let Some(p) = post.as_mut() {
                        let look = crate::chronology::read(&img, r.scale, gy as f32);
                        if look != p.last_look {
                            dump_strip(p, &img, r.scale, gy);
                            p.last_look = look.clone();
                        }
                        p.chronicle.add(&look);
                    }
                    classify(&img, &looks)
                }
                // Nothing changed on screen (a still loading screen): the
                // last verdict still holds.
                Grab::Unchanged => match last {
                    Some(s) => s,
                    None => continue,
                },
                Grab::Lost => {
                    capture = None;
                    last = None;
                    continue;
                }
            };
            last = Some(seen);
            let now = Instant::now();
            first_end = if seen == Seen::End { Some(first_end.unwrap_or(now)) } else { None };
            // The strip is gone once the game moves on.
            if post.as_ref().is_some_and(|p| now >= p.until || matches!(seen, Seen::Chateau | Seen::Expedition)) {
                finish_post(&app, post.take());
            }
            let mut gate = GATE.lock().unwrap();
            let was_fallback = gate.fallback();
            match gate.look(seen, now) {
                Some(true) => crate::logs::line("hunger: expedition started (loading screen)"),
                Some(false) => {
                    crate::logs::line(match seen {
                        Seen::End => "hunger: expedition over (end banner)",
                        Seen::Chateau => "hunger: expedition over (back to the Chateau)",
                        _ => "hunger: expedition over (time limit)",
                    });
                    if seen == Seen::End {
                        let banner = first_end.unwrap_or(now);
                        post = Some(Post::new(banner, now + POST_WINDOW));
                    }
                }
                None => {}
            }
            if !was_fallback && gate.fallback() {
                crate::logs::line("hunger: no loading screen recognised in 20 min; recording the whole session");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    /// Feed one look per second from `from`; returns the next second.
    fn feed(g: &mut Gate, t0: Instant, from: u64, seen: Seen, n: u64) -> u64 {
        for i in 0..n {
            g.look(seen, at(t0, from + i));
        }
        from + n
    }

    #[test]
    fn lobby_and_menus_do_not_record() {
        let t0 = Instant::now();
        let mut g = Gate::new();
        let t = feed(&mut g, t0, 0, Seen::Chateau, 3); // load into the lobby
        let t = feed(&mut g, t0, t, Seen::Other, 1200); // lobby, queue
        let t = feed(&mut g, t0, t, Seen::Expedition, 1); // one stray frame
        feed(&mut g, t0, t, Seen::Other, 60);
        assert!(!g.wants_recording());
    }

    #[test]
    fn expedition_runs_from_loading_screen_to_end_banner() {
        let t0 = Instant::now();
        let mut g = Gate::new();
        let mut t = feed(&mut g, t0, 0, Seen::Other, 300);
        assert_eq!(g.look(Seen::Expedition, at(t0, t)), None);
        assert_eq!(g.look(Seen::Expedition, at(t0, t + 1)), Some(true));
        t += 2;
        t = feed(&mut g, t0, t, Seen::Other, 1800);
        // A single banner-like frame mid-match doesn't end it.
        t = feed(&mut g, t0, t, Seen::End, 1);
        t = feed(&mut g, t0, t, Seen::Other, 10);
        assert!(g.wants_recording());
        assert_eq!(g.look(Seen::End, at(t0, t)), None);
        assert_eq!(g.look(Seen::End, at(t0, t + 1)), Some(false));
        // Post-game screens and the trip back to the lobby stay off.
        t = feed(&mut g, t0, t + 2, Seen::Other, 60);
        feed(&mut g, t0, t, Seen::Chateau, 3);
        assert!(!g.wants_recording());
    }

    #[test]
    fn leaving_without_a_banner_ends_on_the_chateau_load() {
        let t0 = Instant::now();
        let mut g = Gate::new();
        let t = feed(&mut g, t0, 0, Seen::Expedition, 3);
        let t = feed(&mut g, t0, t, Seen::Other, 600);
        assert!(g.wants_recording());
        feed(&mut g, t0, t, Seen::Chateau, 2);
        assert!(!g.wants_recording());
    }

    #[test]
    fn missed_end_stops_at_time_limit() {
        let t0 = Instant::now();
        let mut g = Gate::new();
        let t = feed(&mut g, t0, 0, Seen::Expedition, 2);
        feed(&mut g, t0, t, Seen::Other, MAX_MATCH.as_secs() - 10);
        assert!(g.wants_recording());
        feed(&mut g, t0, MAX_MATCH.as_secs(), Seen::Other, 10);
        assert!(!g.wants_recording());
    }

    #[test]
    fn falls_back_to_whole_session_when_nothing_recognised() {
        let t0 = Instant::now();
        let mut g = Gate::new();
        feed(&mut g, t0, 0, Seen::Other, FALLBACK_AFTER.as_secs() - 5);
        assert!(!g.wants_recording());
        feed(&mut g, t0, FALLBACK_AFTER.as_secs(), Seen::Other, 10);
        assert!(g.wants_recording());
        // Recognising a screen later hands control back to detection.
        let t = feed(&mut g, t0, FALLBACK_AFTER.as_secs() + 10, Seen::Chateau, 1);
        assert!(!g.wants_recording());
        feed(&mut g, t0, t, Seen::Other, FALLBACK_AFTER.as_secs() * 2);
        assert!(!g.wants_recording());
    }

    #[test]
    fn other_games_always_record() {
        assert!(wants_recording("valorant-win64-shipping.exe"));
    }

    #[test]
    fn regions_scale_and_anchor() {
        let r = regions(1920, 1080).unwrap();
        assert_eq!(r.grab, (55, 392, 1307, 617));
        assert_eq!((r.label.0, r.label.1 + 392.0), (0.0, 950.0));
        assert_eq!(r.centre.0 + 55.0, 960.0);
        let wide = regions(3440, 1440).unwrap();
        assert!((wide.scale - 4.0 / 3.0).abs() < 1e-4);
        assert!(wide.grab.0 + wide.grab.2 <= 3440 && wide.grab.1 + wide.grab.3 <= 1440);
        assert!(regions(800, 600).is_none());
    }

    #[test]
    fn templates_fit_their_bands() {
        for (cols, runs) in [LABEL_INK, CHATEAU_INK] {
            assert!(runs.iter().all(|&(a, n)| a + n <= cols));
        }
    }

    /// Grabs of real 1080p sessions (`testdata/hunger/<class>/*.png`, gray,
    /// exactly the `regions(1920, 1080)` grab; only the bands the classifier
    /// reads are kept, the rest is black).
    #[test]
    fn classifies_real_frames() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/hunger");
        let r = regions(1920, 1080).unwrap();
        let mut checked = 0;
        for (name, want) in
            [("expedition", Seen::Expedition), ("chateau", Seen::Chateau), ("end", Seen::End), ("other", Seen::Other)]
        {
            for entry in std::fs::read_dir(dir.join(name)).unwrap() {
                let path = entry.unwrap().path();
                let (px, w, h) = png_bgra(&path);
                assert_eq!((w, h), (r.grab.2 as usize, r.grab.3 as usize), "{}", path.display());
                let got = classify(&Image { px: &px, w, h }, &r);
                assert_eq!(got, want, "{}", path.display());
                checked += 1;
            }
        }
        assert!(checked >= 20);
    }

    /// Offline backfill: runs the expedition gate and the chronology reader
    /// over keyframes of existing Hunger recordings (1080p) and, with
    /// HUNGER_WRITE=1, writes their kill markers and per-expedition match data.
    ///   HUNGER_BACKFILL="a.mp4;b.mp4|b copy.mp4" HUNGER_UTC_OFFSET=3600 \
    ///   cargo test --lib backfill -- --ignored --nocapture
    /// `|` joins identical copies (read once, written to each). The UTC
    /// offset (seconds) turns the name's local start stamp into Unix time.
    #[test]
    #[ignore]
    fn backfill_recordings() {
        let Ok(list) = std::env::var("HUNGER_BACKFILL") else { return };
        let offset: f64 = std::env::var("HUNGER_UTC_OFFSET").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let write = std::env::var("HUNGER_WRITE").is_ok_and(|v| v == "1");
        for entry in list.split(';').filter(|e| !e.trim().is_empty()) {
            let copies: Vec<&str> = entry.split('|').map(str::trim).collect();
            backfill_one(&copies, offset, write);
        }
    }

    fn backfill_one(copies: &[&str], utc_offset: f64, write: bool) {
        use crate::chronology::{place, Chronicle};
        use crate::matchdata::{MatchInfo, RecordedMatch, RecordingMetadata};
        use std::io::{BufRead, Read};
        let clip = copies[0];
        let probe = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", clip])
            .output()
            .unwrap();
        let duration: f64 = String::from_utf8_lossy(&probe.stdout).trim().parse().expect("duration");
        // Same start as the UI: the name's stamp (local time).
        let stamp = clip.rsplit(['/', '\\']).next().unwrap();
        let digits: Vec<i64> = stamp.split(|c: char| !c.is_ascii_digit()).filter(|d| !d.is_empty()).filter_map(|d| d.parse().ok()).collect();
        let (y, mo, d, h, mi, se) = (digits[0], digits[1], digits[2], digits[3], digits[4], digits[5]);
        let days = days_from_civil(y, mo, d);
        let start_unix = (days * 86400 + h * 3600 + mi * 60 + se) as f64 - utc_offset;
        println!("{clip}: {duration:.0} s, starts {start_unix}");

        let (w, top, rows) = (1920u32, 380u32, 630u32);
        let r = regions(w, 1080).unwrap();
        let mut looks = r;
        let shift = |p: (f32, f32)| (p.0 + r.grab.0 as f32, p.1 + r.grab.1 as f32 - top as f32);
        looks.label = shift(r.label);
        looks.name = shift(r.name);
        looks.centre = shift(r.centre);

        let mut child = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-v", "info", "-skip_frame", "nokey", "-i", clip, "-an", "-vf"])
            .arg(format!("crop={w}:{rows}:0:{top},showinfo"))
            .args(["-fps_mode", "passthrough", "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<f64>();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(t) = line.split("pts_time:").nth(1).and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse().ok()) {
                    let _ = tx.send(t);
                }
            }
        });
        let mut out = child.stdout.take().unwrap();
        let mut frame = vec![0u8; (w * rows * 4) as usize];

        let t0 = Instant::now();
        let mut gate = Gate::new();
        let mut first_end: Option<f64> = None;
        let mut began: Option<f64> = None;
        // (expedition start, banner, chronicle, read until)
        let mut post: Option<(Option<f64>, f64, Chronicle, f64)> = None;
        let mut strips: Vec<(Option<f64>, f64, Vec<crate::chronology::Event>)> = Vec::new();
        let finish = |post: &mut Option<(Option<f64>, f64, Chronicle, f64)>, strips: &mut Vec<_>| {
            if let Some((began, banner, chronicle, _)) = post.take() {
                println!("  {banner:7.0} s: chronology {} events", chronicle.events().len());
                if !chronicle.is_empty() {
                    strips.push((began, banner, chronicle.events()));
                }
            }
        };
        while out.read_exact(&mut frame).is_ok() {
            let Ok(pts) = rx.recv() else { break };
            let img = Image { px: &frame, w: w as usize, h: rows as usize };
            if let Some(p) = post.as_mut() {
                p.2.add(&crate::chronology::read(&img, 1.0, top as f32));
            }
            let seen = classify(&img, &looks);
            first_end = if seen == Seen::End { Some(first_end.unwrap_or(pts)) } else { None };
            if post.as_ref().is_some_and(|p| pts >= p.3 || matches!(seen, Seen::Chateau | Seen::Expedition)) {
                finish(&mut post, &mut strips);
            }
            match gate.look(seen, t0 + Duration::from_secs_f64(pts)) {
                Some(true) => {
                    began = Some(pts);
                    println!("  {pts:7.0} s: expedition started");
                }
                Some(false) => {
                    println!("  {pts:7.0} s: expedition over ({seen:?})");
                    if seen == Seen::End {
                        let banner = first_end.unwrap_or(pts);
                        post = Some((began, banner, Chronicle::default(), pts + POST_WINDOW.as_secs_f64()));
                    }
                    began = None;
                }
                None => {}
            }
        }
        finish(&mut post, &mut strips);
        let _ = child.wait();

        let mut kills = Vec::new();
        let mut matches = Vec::new();
        for (began, banner, events) in &strips {
            let Some(placed) = place(events, *banner, duration) else {
                println!("  {banner:7.0} s: no extraction or death read; not placed");
                continue;
            };
            println!(
                "  {banner:7.0} s: {} {} kills ({} players), {} enemies downed, {} deaths, {} revives, clock 0:00 at {:.0} s",
                if placed.extracted { "extracted," } else { "died," },
                placed.kills.len(),
                placed.player_kills.len(),
                placed.downs.len(),
                placed.deaths.len(),
                placed.revives.len(),
                placed.clock_zero
            );
            kills.extend(placed.kills.iter().copied());
            let clock_start = start_unix + placed.clock_zero;
            let mut info = MatchInfo { id: format!("hunger-{}", clock_start as u64), game: HUNGER_EXE.into(), source: "hunger-chronology".into(), ..Default::default() };
            fill_info(&mut info, clock_start, &placed);
            let start = began.unwrap_or(placed.clock_zero).max(0.0);
            matches.push(RecordedMatch { start, end: (*banner).min(duration), info });
        }
        println!("  {} expeditions placed, {} kills", matches.len(), kills.len());
        if !write {
            return;
        }
        let data = RecordingMetadata { version: 1, is_session: true, matches, rounds: Vec::new() };
        for copy in copies {
            add_markers(copy, &kills);
            crate::matchdata::write_json(&crate::matchdata::path(copy).unwrap(), &data).unwrap();
            println!("  written: {copy}");
        }
    }

    /// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    fn png_bgra(path: &std::path::Path) -> (Vec<u8>, usize, usize) {
        let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        let channels = info.color_type.samples();
        let mut px = Vec::with_capacity(info.width as usize * info.height as usize * 4);
        for c in buf[..info.buffer_size()].chunks(channels) {
            if channels < 3 {
                px.extend_from_slice(&[c[0], c[0], c[0], 255]);
            } else {
                px.extend_from_slice(&[c[2], c[1], c[0], 255]);
            }
        }
        (px, info.width as usize, info.height as usize)
    }
}
