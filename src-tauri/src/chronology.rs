//! Hunger's post-game "Chronology of Events" strip, read off the screen.
//!
//! After an expedition the game lists what happened as a row of slots, each a
//! time label ("12:34" on the expedition's clock) over an icon (mob kill,
//! player kill, down, revive, death, extraction...). The strip scrolls one
//! slot at a time during the XP tally, so every look sees a window of it;
//! `Chronicle` stitches the windows back into one list.
//!
//! The clock is the world's, not the player's: it starts before the player
//! joins (0:00 is when the expedition was created). It is anchored from the
//! end instead: the last event (extraction or death) happened about a second
//! before the end banner, whose time on the recording the detector knows.
//!
//! Slots sit at equal spacing whatever their times, so times come from the
//! labels (digit templates), kinds from the icons (colour templates). Both
//! template sets were taken from 1080p captures (`chronology.bin`: ten 14x8
//! digit masks, then ten 15x15 RGB icon averages, in `Kind` order).

use crate::hunger::Image;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Expedition start (0:00).
    Spawn,
    /// AI enemy killed (jawless skull).
    Mob,
    /// Player killed (full skull).
    Player,
    /// Anatomical heart: an enemy downed by the player, not the player going
    /// down (it shows while the player is at full health shooting someone,
    /// seconds before the matching player kills).
    Down,
    /// Revived (green heart).
    Revive,
    /// Died: the run is over.
    Death,
    Hourglass,
    Tag,
    Star,
    /// Extracted: the run is over.
    Extract,
}

const KINDS: [Kind; 10] = [
    Kind::Spawn,
    Kind::Mob,
    Kind::Player,
    Kind::Down,
    Kind::Revive,
    Kind::Death,
    Kind::Hourglass,
    Kind::Tag,
    Kind::Star,
    Kind::Extract,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// Seconds on the expedition clock.
    pub t: u32,
    pub kind: Kind,
}

static DATA: &[u8] = include_bytes!("chronology.bin");
const DIGIT_ROWS: usize = 14;
const DIGIT_COLS: usize = 8;
const DIGIT_LEN: usize = DIGIT_ROWS * DIGIT_COLS;
const ICON_CELLS: usize = 15;
const ICON_LEN: usize = ICON_CELLS * ICON_CELLS * 3;

fn digit_template(d: usize) -> &'static [u8] {
    &DATA[d * DIGIT_LEN..(d + 1) * DIGIT_LEN]
}

fn icon_template(k: usize) -> &'static [u8] {
    let base = 10 * DIGIT_LEN;
    &DATA[base + k * ICON_LEN..base + (k + 1) * ICON_LEN]
}

// ---- Layout (1080p reference) -------------------------------------------

/// Rows of the screen the reader needs: the label boxes and icons.
pub const BAND: (f32, f32) = (380.0, 515.0);
/// Label box: top border row, a row through the side borders, accepted
/// widths of the top border run.
const BOX_TOP: i32 = 391;
const BOX_SIDE: i32 = 405;
const BOX_WIDTHS: std::ops::RangeInclusive<i32> = 52..=62;
const BOX_INK: i16 = 110;
/// Glyph cells inside a box ("Dd:dd"; a dim leading digit means zero), from
/// the box's left edge.
const DIGIT_TOP: i32 = 398;
const DIGIT_X: [i32; 4] = [7, 17, 33, 43];
const DIGIT_INK: i16 = 100;
/// Worst glyph distance (mismatched pixels) for a label to count.
const DIGIT_MAX: f32 = 8.0;
/// Icon square under the box.
const ICON_TOP: i32 = 445;
const ICON_SIZE: i32 = 60;
/// Mean per-channel distance beyond which the icon is unknown.
const ICON_MAX: f32 = 30.0;
/// Boxes this close to the screen edge are cut off or fading.
const EDGE: i32 = 20;

/// The screen as seen at 1080p: `img` holds client rows from `y0` down, at
/// UI scale `s`.
struct View<'a> {
    img: &'a Image<'a>,
    s: f32,
    y0: f32,
}

impl View<'_> {
    fn width(&self) -> i32 {
        (self.img.w as f32 / self.s) as i32
    }

    fn bgr(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        let (px, py) = ((x as f32 * self.s).round(), (y as f32 * self.s - self.y0).round());
        if px < 0.0 || py < 0.0 || px as usize >= self.img.w || py as usize >= self.img.h {
            return None;
        }
        let i = (py as usize * self.img.w + px as usize) * 4;
        Some([self.img.px[i], self.img.px[i + 1], self.img.px[i + 2]])
    }

    fn luma(&self, x: i32, y: i32) -> i16 {
        self.bgr(x, y).map_or(0, |[b, g, r]| ((29 * b as i32 + 150 * g as i32 + 77 * r as i32) >> 8) as i16)
    }

    /// Left edges of the label boxes, left to right.
    fn boxes(&self) -> Vec<i32> {
        let w = self.width();
        let bright = |x: i32, y: i32| self.luma(x, y) > BOX_INK;
        let mut out = Vec::new();
        let mut x = 0;
        while x < w {
            if bright(x, BOX_TOP) {
                let start = x;
                while x < w && bright(x, BOX_TOP) {
                    x += 1;
                }
                let sides = (start - 2..start + 2).any(|c| bright(c, BOX_SIDE)) && (x - 2..x + 2).any(|c| bright(c, BOX_SIDE));
                let ink = (400..412).any(|y| (start + 3..x - 3).any(|c| bright(c, y)));
                if BOX_WIDTHS.contains(&(x - start)) && sides && ink {
                    out.push(start - 1);
                }
            }
            x += 1;
        }
        out
    }

    /// The label's time in seconds, if every glyph reads cleanly.
    fn time(&self, left: i32) -> Option<u32> {
        let mut digits = [0u32; 4];
        for (i, dx) in DIGIT_X.iter().enumerate() {
            let mut cell = [false; DIGIT_LEN];
            for r in 0..DIGIT_ROWS {
                for c in 0..DIGIT_COLS {
                    cell[r * DIGIT_COLS + c] = self.luma(left + dx + c as i32, DIGIT_TOP + r as i32) > DIGIT_INK;
                }
            }
            let distance = |t: &[u8]| -> f32 { cell.iter().zip(t).map(|(&on, &v)| (if on { 255.0 } else { 0.0 } - v as f32).abs()).sum::<f32>() / 255.0 };
            let (mut best, mut best_d) = (None, f32::MAX);
            for d in 0..10 {
                let dd = distance(digit_template(d));
                if dd < best_d {
                    (best, best_d) = (Some(d as u32), dd);
                }
            }
            // Blank cell: only the leading minute digit may be missing.
            let blank = cell.iter().filter(|&&on| on).count() as f32;
            if i == 0 && blank < best_d {
                (best, best_d) = (Some(0), blank);
            }
            if best_d > DIGIT_MAX {
                return None;
            }
            digits[i] = best?;
        }
        if digits[2] > 5 {
            return None;
        }
        Some((digits[0] * 10 + digits[1]) * 60 + digits[2] * 10 + digits[3])
    }

    fn icon(&self, left: i32) -> Option<Kind> {
        let cell = ICON_SIZE / ICON_CELLS as i32;
        let mut feat = [0f32; ICON_LEN];
        for cy in 0..ICON_CELLS as i32 {
            for cx in 0..ICON_CELLS as i32 {
                let mut sum = [0u32; 3];
                for y in 0..cell {
                    for x in 0..cell {
                        let [b, g, r] = self.bgr(left + cx * cell + x, ICON_TOP + cy * cell + y)?;
                        sum[0] += r as u32;
                        sum[1] += g as u32;
                        sum[2] += b as u32;
                    }
                }
                let i = (cy as usize * ICON_CELLS + cx as usize) * 3;
                for ch in 0..3 {
                    feat[i + ch] = sum[ch] as f32 / (cell * cell) as f32;
                }
            }
        }
        let (mut best, mut best_d) = (0, f32::MAX);
        for k in 0..KINDS.len() {
            let d = feat.iter().zip(icon_template(k)).map(|(a, &b)| (a - b as f32).abs()).sum::<f32>() / ICON_LEN as f32;
            if d < best_d {
                (best, best_d) = (k, d);
            }
        }
        (best_d <= ICON_MAX).then_some(KINDS[best])
    }
}

/// The slots visible in one look, left to right. `img` holds client rows
/// from `y0` on (it must cover `BAND`), at UI scale `s` (height / 1080).
/// A slot whose label or icon doesn't read cleanly is left out (the stitcher
/// copes with holes); empty when the strip isn't on screen.
pub fn read(img: &Image, s: f32, y0: f32) -> Vec<Event> {
    let view = View { img, s, y0 };
    let w = view.width();
    let mut out = Vec::new();
    for left in view.boxes() {
        if left < EDGE || left + ICON_SIZE > w - EDGE {
            continue;
        }
        if let (Some(t), Some(kind)) = (view.time(left), view.icon(left)) {
            out.push(Event { t, kind });
        }
    }
    // The strip is in time order; anything else is a misread.
    if out.windows(2).any(|p| p[1].t < p[0].t) {
        return Vec::new();
    }
    out
}

/// The whole strip, stitched from overlapping looks. The strip is in time
/// order, so slots are kept sorted by time and each look's events go in by
/// their times: a slot missed by one look (misread, or scrolled past between
/// looks) is filled in by any later look that shows it. Two events can share
/// a second; they are told apart by their order within the look. Each slot's
/// kind is a vote.
#[derive(Debug, Default)]
pub struct Chronicle {
    slots: Vec<(u32, [u16; 10])>,
}

impl Chronicle {
    pub fn add(&mut self, look: &[Event]) {
        let Some(first) = look.first() else { return };
        // A look must share a time with what's known or lie past it; one
        // that fits nowhere is a misread.
        let anchored = match self.slots.last() {
            None => true,
            Some(&(last, _)) => first.t >= last || look.iter().any(|e| self.slots.iter().any(|s| s.0 == e.t)),
        };
        if !anchored {
            return;
        }
        let mut i = 0;
        while i < look.len() {
            let t = look[i].t;
            let run = look[i..].iter().take_while(|e| e.t == t).count();
            let start = self.slots.partition_point(|s| s.0 < t);
            let have = self.slots[start..].iter().take_while(|s| s.0 == t).count();
            for (j, e) in look[i..i + run].iter().enumerate() {
                let k = KINDS.iter().position(|&k| k == e.kind).unwrap_or(0);
                if j < have {
                    self.slots[start + j].1[k] += 1;
                } else {
                    let mut votes = [0; 10];
                    votes[k] = 1;
                    self.slots.insert(start + j, (t, votes));
                }
            }
            i += run;
        }
    }

    pub fn events(&self) -> Vec<Event> {
        self.slots
            .iter()
            .map(|(t, votes)| {
                let k = (0..10).max_by_key(|&k| (votes[k], std::cmp::Reverse(k))).unwrap_or(0);
                Event { t: *t, kind: KINDS[k] }
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Seconds between the last event and the end banner.
const END_LAG: f64 = 1.0;

/// The events placed on a recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// Recording seconds at which the expedition clock read 0:00 (may be
    /// negative: the clock starts before the player joins).
    pub clock_zero: f64,
    /// Kills (mob and player), in recording seconds.
    pub kills: Vec<f64>,
    /// Player kills (the rest of `kills` are mobs), in expedition-clock seconds.
    pub player_kills: Vec<f64>,
    /// Enemies downed, the player's death (at most one: it ends the run) and
    /// revives, in expedition-clock seconds.
    pub downs: Vec<f64>,
    pub deaths: Vec<f64>,
    pub revives: Vec<f64>,
    /// Extracted (true) or died (false).
    pub extracted: bool,
}

/// Place a strip on a recording whose end banner showed `banner` seconds in.
/// Needs the full strip: it must end in an extraction or death.
pub fn place(events: &[Event], banner: f64, duration: f64) -> Option<Placed> {
    let last = events.last()?;
    if !matches!(last.kind, Kind::Extract | Kind::Death) {
        return None;
    }
    let clock_zero = banner - END_LAG - last.t as f64;
    let at = |e: &Event| clock_zero + e.t as f64;
    let kills = events
        .iter()
        .filter(|e| matches!(e.kind, Kind::Mob | Kind::Player))
        .map(at)
        .filter(|&t| (0.0..=duration).contains(&t))
        .collect();
    let clock = |kinds: &[Kind]| events.iter().filter(|e| kinds.contains(&e.kind)).map(|e| e.t as f64).collect::<Vec<_>>();
    Some(Placed {
        clock_zero,
        kills,
        player_kills: clock(&[Kind::Player]),
        downs: clock(&[Kind::Down]),
        deaths: clock(&[Kind::Death]),
        revives: clock(&[Kind::Revive]),
        extracted: last.kind == Kind::Extract,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    fn fixture(name: &str) -> (Vec<u8>, usize, usize) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/hunger/chronology").join(format!("{name}.png"));
        let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        let channels = info.color_type.samples();
        let mut px = Vec::with_capacity(info.width as usize * info.height as usize * 4);
        for c in buf[..info.buffer_size()].chunks(channels) {
            px.extend_from_slice(&if channels < 3 { [c[0], c[0], c[0], 255] } else { [c[2], c[1], c[0], 255] });
        }
        (px, info.width as usize, info.height as usize)
    }

    /// Fixtures are 1080p screens cropped to rows 380..515.
    fn look(name: &str) -> Vec<(String, Kind)> {
        let (px, w, h) = fixture(name);
        read(&Image { px: &px, w, h }, 1.0, 380.0).into_iter().map(|e| (format!("{}:{:02}", e.t / 60, e.t % 60), e.kind)).collect()
    }

    fn ev(list: &[(&str, Kind)]) -> Vec<(String, Kind)> {
        list.iter().map(|(t, k)| (t.to_string(), *k)).collect()
    }

    #[test]
    fn reads_labels_and_icons() {
        assert_eq!(look("m4800_a"), ev(&[("0:00", Spawn), ("6:16", Mob), ("6:26", Star), ("6:36", Mob), ("6:37", Mob)]));
        assert_eq!(look("m11095_a"), ev(&[("12:23", Down), ("13:01", Player), ("13:01", Player), ("13:40", Hourglass), ("18:40", Hourglass), ("20:19", Tag)]));
        assert_eq!(look("m15396_b"), ev(&[("9:29", Player), ("9:29", Player), ("9:46", Mob), ("9:58", Revive), ("10:09", Mob), ("11:13", Hourglass)]));
        assert_eq!(look("m17911_a"), ev(&[("26:49", Down), ("27:37", Hourglass), ("29:06", Down), ("29:16", Player), ("31:55", Extract)]));
        assert_eq!(look("m9257_a"), ev(&[("7:06", Mob), ("7:14", Mob), ("8:39", Down), ("8:41", Down), ("9:14", Death)]));
    }

    #[test]
    fn gameplay_has_no_strip() {
        assert!(look("gameplay").is_empty());
    }

    #[test]
    fn stitches_overlapping_looks() {
        let mut c = Chronicle::default();
        for name in ["m15396_a", "m15396_b", "m15396_b", "m15396_c"] {
            let (px, w, h) = fixture(name);
            c.add(&read(&Image { px: &px, w, h }, 1.0, 380.0));
        }
        let got: Vec<(u32, Kind)> = c.events().iter().map(|e| (e.t, e.kind)).collect();
        assert_eq!(
            got,
            vec![
                (549, Down),
                (551, Down),
                (569, Player),
                (569, Player),
                (586, Mob),
                (598, Revive),
                (609, Mob),
                (673, Hourglass),
                (832, Mob),
                (860, Mob),
            ]
        );
    }

    fn e(t: u32, kind: Kind) -> Event {
        Event { t, kind }
    }

    #[test]
    fn stitching_keeps_repeated_times_and_skips_stray_looks() {
        let mut c = Chronicle::default();
        c.add(&[e(0, Spawn), e(10, Mob), e(10, Mob)]);
        c.add(&[e(10, Mob), e(10, Mob), e(20, Player)]);
        c.add(&[e(20, Player), e(30, Extract)]);
        // A look that fits nowhere (misread) is dropped.
        c.add(&[e(5, Mob), e(6, Mob)]);
        // A misread kind is outvoted.
        c.add(&[e(10, Mob), e(10, Tag), e(20, Player)]);
        c.add(&[e(10, Mob), e(10, Mob), e(20, Player)]);
        assert_eq!(c.events(), vec![e(0, Spawn), e(10, Mob), e(10, Mob), e(20, Player), e(30, Extract)]);
    }

    /// 2026-12-12 13:58 expedition: the strip jumped past 16:09..37:10 between
    /// readable looks, the stitcher appended the far look and then refused
    /// every look that showed the gap, so the kills at 24:30 were lost.
    #[test]
    fn stitching_fills_slots_skipped_between_looks() {
        let mut c = Chronicle::default();
        c.add(&[e(0, Spawn), e(769, Down), e(772, Player), e(772, Player), e(969, Player)]);
        // Scrolled further than a window before the next clean look.
        c.add(&[e(2230, Mob), e(2499, Extract)]);
        // The skipped stretch shows later (strip scrolled back, or a look
        // that read only part of it).
        c.add(&[e(969, Player), e(1470, Player), e(1476, Player), e(1500, Mob)]);
        c.add(&[e(1500, Mob), e(1800, Hourglass), e(2230, Mob)]);
        assert_eq!(
            c.events(),
            vec![
                e(0, Spawn),
                e(769, Down),
                e(772, Player),
                e(772, Player),
                e(969, Player),
                e(1470, Player),
                e(1476, Player),
                e(1500, Mob),
                e(1800, Hourglass),
                e(2230, Mob),
                e(2499, Extract)
            ]
        );
    }

    #[test]
    fn stitching_keeps_looks_with_a_misread_slot() {
        let mut c = Chronicle::default();
        c.add(&[e(0, Spawn), e(10, Mob), e(20, Mob), e(30, Player)]);
        // 20 misread and left out: the rest still counts, nothing shifts.
        c.add(&[e(10, Mob), e(30, Player), e(40, Mob)]);
        // A duplicate second cut at the window edge votes on its first copy.
        c.add(&[e(40, Mob), e(50, Player), e(50, Player)]);
        c.add(&[e(50, Player), e(60, Extract)]);
        assert_eq!(
            c.events(),
            vec![e(0, Spawn), e(10, Mob), e(20, Mob), e(30, Player), e(40, Mob), e(50, Player), e(50, Player), e(60, Extract)]
        );
    }

    /// Same match: three hearts (12:49, 15:51, 15:55) while the player was at
    /// full health shooting enemies, then an extraction. No deaths.
    #[test]
    fn enemy_downs_are_not_deaths() {
        let events = [e(0, Spawn), e(769, Down), e(772, Player), e(772, Player), e(951, Down), e(955, Down), e(969, Player), e(2499, Extract)];
        let p = place(&events, 2207.0, 2209.0).unwrap();
        assert!(p.extracted);
        assert!(p.deaths.is_empty());
        assert_eq!(p.downs, vec![769.0, 951.0, 955.0]);
        assert_eq!(p.player_kills, vec![772.0, 772.0, 969.0]);
    }

    #[test]
    fn places_events_from_the_end_banner() {
        // Match from the test recording: died at 9:14, banner 9257 s into the
        // session; here the expedition recording starts at 8710 s.
        let events = [e(0, Spawn), e(133, Mob), e(519, Down), e(521, Down), e(554, Death)];
        let p = place(&events, 9257.0 - 8710.0, 560.0).unwrap();
        assert_eq!(p.clock_zero, 9257.0 - 8710.0 - 1.0 - 554.0);
        assert_eq!(p.kills, vec![p.clock_zero + 133.0]);
        assert_eq!(p.downs, vec![519.0, 521.0]);
        assert_eq!(p.deaths, vec![554.0]);
        assert!(!p.extracted);
        // Without the closing event the strip can't be anchored.
        assert_eq!(place(&events[..4], 547.0, 560.0), None);
    }

    #[test]
    fn placing_drops_kills_outside_the_recording() {
        let events = [e(0, Spawn), e(10, Mob), e(500, Player), e(600, Extract)];
        let p = place(&events, 120.0, 200.0).unwrap();
        // Clock zero 481 s before the recording: 10 s is before it started.
        assert_eq!(p.clock_zero, -481.0);
        assert_eq!(p.kills, vec![19.0]);
        assert_eq!(p.player_kills, vec![500.0]);
        assert!(p.extracted);
    }
}
