import { test } from "node:test";
import assert from "node:assert/strict";
import { clampGain, clampBoost, trackPlayback, MediaPool, Booster, MAX_GAIN, TrackSync, livePoolElements, SYNC_SETTLE_MS, SYNC_COOLDOWN_MS } from "../src/track-playback.ts";

test("clampGain keeps volume in 0..1 and defaults bad values to 1", () => {
  assert.equal(clampGain(undefined), 1);
  assert.equal(clampGain(NaN), 1);
  assert.equal(clampGain(Infinity), 1);
  assert.equal(clampGain(2), 1);
  assert.equal(clampGain(-0.5), 0);
  assert.equal(clampGain(0.3), 0.3);
});

test("mix-only at any volume plays on the video, no extra elements", () => {
  assert.deepEqual(trackPlayback(new Set([0]), { 0: 0.3 }, 4), { mode: "video", volume: 0.3 });
  assert.deepEqual(trackPlayback(new Set([0]), {}, 4), { mode: "video", volume: 1 });
  assert.deepEqual(trackPlayback(new Set([0]), { 0: 1.5 }, 4), { mode: "video", volume: 1.5 });
  assert.deepEqual(trackPlayback(new Set([0]), { 0: 5 }, 4), { mode: "video", volume: MAX_GAIN });
});

test("nothing heard mutes the video instead of mounting elements", () => {
  assert.deepEqual(trackPlayback(new Set(), {}, 4), { mode: "video", volume: 0 });
});

test("single-track files always play on the video", () => {
  assert.equal(trackPlayback(new Set([1]), {}, 1).mode, "video");
  assert.equal(trackPlayback(new Set([1]), {}, 0).mode, "video");
});

test("other tracks need elements, sorted and deduped", () => {
  assert.deepEqual(trackPlayback(new Set([3, 1]), {}, 4), { mode: "elements", tracks: [1, 3] });
});

function fakeMedia(log, track) {
  return {
    track,
    pause: () => log.push(`pause ${track}`),
    removeAttribute: (n) => log.push(`remove-${n} ${track}`),
    load: () => log.push(`load ${track}`),
    remove: () => log.push(`detach ${track}`),
  };
}

test("MediaPool creates one element per track, however often it is asked", () => {
  const log = [];
  let made = 0;
  const pool = new MediaPool((t) => { made++; return fakeMedia(log, t); });
  for (let i = 0; i < 50; i++) pool.sync([1, 3]);
  assert.equal(made, 2);
  assert.equal(pool.get(1), pool.get(1));
  assert.equal(made, 2);
});

test("MediaPool fully releases tracks it no longer needs", () => {
  const log = [];
  const pool = new MediaPool((t) => fakeMedia(log, t));
  pool.sync([1, 3]);
  pool.sync([3]);
  assert.equal(pool.has(1), false);
  assert.deepEqual(log, ["pause 1", "remove-src 1", "load 1", "detach 1"]);
  pool.releaseAll();
  assert.equal(pool.all().length, 0);
  assert.ok(log.includes("detach 3"));
});

test("MediaPool still detaches when pause throws", () => {
  const log = [];
  const pool = new MediaPool((t) => ({ ...fakeMedia(log, t), pause: () => { throw new Error("x"); } }));
  pool.sync([2]);
  assert.throws(() => pool.releaseAll());
  assert.ok(log.includes("detach 2"));
  assert.equal(pool.has(2), false);
});

test("clampBoost allows up to 200% and defaults bad values to 100%", () => {
  assert.equal(MAX_GAIN, 2);
  assert.equal(clampBoost(1.5), 1.5);
  assert.equal(clampBoost(9), 2);
  assert.equal(clampBoost(-1), 0);
  assert.equal(clampBoost(NaN), 1);
  assert.equal(clampBoost(undefined), 1);
});

function fakeContext(stats = { contexts: 0, sources: 0, gains: 0, disconnects: 0 }) {
  const param = (v) => ({ value: v });
  const node = (extra = {}) => ({ connect() {}, disconnect() { stats.disconnects++; }, ...extra });
  const ctx = {
    state: "running",
    destination: {},
    resume: async () => {},
    createMediaElementSource(el) {
      if (el.captured) throw new Error("InvalidStateError: already connected");
      el.captured = true;
      stats.sources++;
      return node();
    },
    createGain() { stats.gains++; return node({ gain: param(1) }); },
    createDynamicsCompressor() {
      return node({ threshold: param(0), knee: param(0), ratio: param(1), attack: param(0), release: param(0) });
    },
  };
  return { stats, make: () => { stats.contexts++; return ctx; } };
}

test("Booster leaves Web Audio alone until a boost is asked for", () => {
  const { stats, make } = fakeContext();
  const b = new Booster(make);
  const el = { volume: 1 };
  for (const v of [0, 0.3, 0.75, 1]) b.set(el, v);
  assert.equal(el.volume, 1);
  assert.equal(stats.contexts, 0);
  assert.equal(b.has(el), false);
});

test("Booster builds one graph per element across many slider moves", () => {
  const { stats, make } = fakeContext();
  const b = new Booster(make);
  const el = { volume: 1 };
  const gains = [];
  for (let i = 0; i <= 200; i++) {
    b.set(el, i / 100);
    if (b.has(el)) gains.push(el.volume);
  }
  b.set(el, 0.5);
  b.set(el, 1.8);
  assert.equal(stats.sources, 1);
  assert.equal(stats.gains, 1);
  assert.ok(gains.every((v) => v === 1), "element plays at 1; the gain node does the rest");
  assert.equal(b.size, 1);
});

test("Booster clamps the gain node and keeps it below the slider top", () => {
  const { make } = fakeContext();
  const ctx = make();
  let gainNode;
  const wrapped = { ...ctx, createGain() { gainNode = ctx.createGain(); return gainNode; } };
  const b = new Booster(() => wrapped);
  const el = { volume: 1 };
  b.set(el, 1.5);
  assert.equal(gainNode.gain.value, 1.5);
  b.set(el, 50);
  assert.equal(gainNode.gain.value, MAX_GAIN);
  b.set(el, Infinity);
  assert.equal(gainNode.gain.value, 1);
  b.set(el, -3);
  assert.equal(gainNode.gain.value, 0);
  b.set(el, 0.4);
  assert.equal(gainNode.gain.value, 0.4);
});

test("Booster disconnects released elements and keeps the rest", () => {
  const { stats, make } = fakeContext();
  const b = new Booster(make);
  const a = { volume: 1, gone: false };
  const c = { volume: 1, gone: false };
  b.set(a, 2);
  b.set(c, 2);
  a.gone = true;
  b.releaseWhere((el) => el.gone);
  assert.equal(b.has(a), false);
  assert.equal(b.has(c), true);
  assert.equal(stats.disconnects, 3);
});

test("Booster falls back to 100% when an element can't be captured", () => {
  const { stats, make } = fakeContext();
  const el = { volume: 1, captured: true };
  const b = new Booster(make);
  b.set(el, 1.7);
  assert.equal(el.volume, 1);
  assert.equal(b.has(el), false);
  assert.equal(stats.gains, 0);
  assert.equal(new Booster(() => null).has(el), false);
});

// --- TrackSync: the video is the one clock ---

function fakeTimers() {
  let t = 0, id = 0;
  const timeouts = new Map(), intervals = new Map();
  return {
    now: () => t,
    setTimeout(fn, ms) { timeouts.set(++id, { fn, at: t + ms }); return id; },
    clearTimeout(i) { timeouts.delete(i); },
    setInterval(fn, ms) { intervals.set(++id, { fn, ms, next: t + ms }); return id; },
    clearInterval(i) { intervals.delete(i); },
    advance(ms) {
      const end = t + ms;
      for (;;) {
        let best = null;
        for (const [k, o] of timeouts) if (o.at <= end && (!best || o.at < best.at)) best = { k, at: o.at, fn: o.fn, once: true };
        for (const [k, o] of intervals) if (o.next <= end && (!best || o.next < best.at)) best = { k, at: o.next, fn: o.fn, once: false };
        if (!best) break;
        t = best.at;
        if (best.once) timeouts.delete(best.k); else intervals.get(best.k).next += intervals.get(best.k).ms;
        best.fn();
      }
      t = end;
    },
    pending: () => timeouts.size,
  };
}

function fakeVideo() {
  const handlers = new Map();
  const v = {
    paused: true, seeking: false, playbackRate: 1, readyState: 4,
    writes: 0, _t: 0,
    get currentTime() { return this._t; },
    set currentTime(x) { this.writes++; this._t = x; },
    addEventListener(type, fn) { (handlers.get(type) ?? handlers.set(type, new Set()).get(type)).add(fn); },
    removeEventListener(type, fn) { handlers.get(type)?.delete(fn); },
    emit(type) { for (const fn of handlers.get(type) ?? []) fn(); },
    listeners: () => [...handlers.values()].reduce((n, s) => n + s.size, 0),
    // Clock moves without writes (playback).
    tick(dt) { this._t += dt; },
  };
  return v;
}

function fakeTrack(t = 0) {
  return {
    _t: t, seeks: 0, paused: true, seeking: false, readyState: 4, playbackRate: 1,
    get currentTime() { return this._t; },
    set currentTime(x) { this.seeks++; this._t = x; },
    play() { this.paused = false; return Promise.resolve(); },
    pause() { this.paused = true; },
  };
}

/** A timeline drag: seeking/seeked/playing per step, as the log showed. */
function drag(v, timers, targets, gapMs = 100) {
  for (const t of targets) {
    v.seeking = true; v.emit("seeking");
    v._t = t;
    v.seeking = false; v.emit("seeked"); v.emit("playing");
    timers.advance(gapMs);
  }
}

test("track sync never moves the video", () => {
  const timers = fakeTimers();
  const v = fakeVideo();
  const tracks = [fakeTrack(), fakeTrack(5)];
  const s = new TrackSync(v, () => tracks, { timers });
  v.paused = false; v.emit("play"); v.emit("playing");
  drag(v, timers, [436, 434, 432, 434, 436, 434, 432, 428, 428.2]);
  timers.advance(10_000);
  for (const tr of tracks) tr._t += 4; // tracks drift far off
  timers.advance(10_000);
  v.emit("waiting"); v.emit("playing"); v.emit("pause"); v.emit("ratechange");
  s.join(tracks[0]);
  s.dispose();
  assert.equal(v.writes, 0);
});

test("a timeline drag moves each track once, after it settles", () => {
  const timers = fakeTimers();
  const v = fakeVideo();
  const tracks = [fakeTrack(), fakeTrack()];
  new TrackSync(v, () => tracks, { timers });
  v.paused = false;
  drag(v, timers, [302, 304, 322, 330, 336, 346, 358, 366, 374, 384, 388, 392], 100);
  // Mid-drag: no track seeks yet, and none plays the stale spot.
  assert.deepEqual(tracks.map((t) => t.seeks), [0, 0]);
  assert.ok(tracks.every((t) => t.paused));
  timers.advance(SYNC_SETTLE_MS);
  assert.deepEqual(tracks.map((t) => t.seeks), [1, 1]);
  assert.ok(tracks.every((t) => t._t === 392 && !t.paused));
});

test("no re-seek within tolerance, and drift resyncs at most once per cooldown", () => {
  const timers = fakeTimers();
  const v = fakeVideo();
  const tr = fakeTrack(100.1);
  v._t = 100;
  new TrackSync(v, () => [tr], { timers });
  v.paused = false; v.emit("playing");
  assert.equal(tr.seeks, 0, "0.1 s off is in step");
  for (let i = 0; i < 20; i++) { v.tick(1); tr._t += 1.02; timers.advance(1000); }
  // ~0.4 s off after a few seconds: one resync, then it holds.
  const first = tr.seeks;
  assert.ok(first >= 1 && first <= 2, `seeks ${first}`);
  // A player that always lands late reads as drift each check; the cooldown caps it.
  const lagging = fakeTrack(0);
  const timers2 = fakeTimers();
  const v2 = Object.assign(fakeVideo(), { paused: false, _t: 50 });
  Object.defineProperty(lagging, "currentTime", { get() { return v2._t - 1; }, set() { this.seeks++; } });
  new TrackSync(v2, () => [lagging], { timers: timers2 });
  const before = lagging.seeks;
  timers2.advance(30_000);
  assert.ok(lagging.seeks - before <= Math.ceil(30_000 / SYNC_COOLDOWN_MS), `seeks ${lagging.seeks - before}`);
});

test("players still loading or seeking are left alone", () => {
  const timers = fakeTimers();
  const v = Object.assign(fakeVideo(), { _t: 200 });
  const loading = Object.assign(fakeTrack(0), { readyState: 0 });
  const busy = Object.assign(fakeTrack(0), { seeking: true });
  new TrackSync(v, () => [loading, busy], { timers });
  v.paused = false; v.emit("playing");
  timers.advance(5000);
  assert.equal(loading.seeks + busy.seeks, 0);
});

test("dispose removes every listener and timer", () => {
  const timers = fakeTimers();
  const v = fakeVideo();
  const s = new TrackSync(v, () => [fakeTrack()], { timers });
  v.emit("seeked");
  s.dispose();
  assert.equal(v.listeners(), 0);
  assert.equal(timers.pending(), 0);
});

test("waiting/playing churn never re-seeks the tracks", () => {
  const timers = fakeTimers();
  const v = Object.assign(fakeVideo(), { paused: false, _t: 300 });
  const tracks = [fakeTrack(300), fakeTrack(300.1)];
  const s = new TrackSync(v, () => tracks, { timers });
  for (let i = 0; i < 50; i++) {
    v.readyState = 2; v.emit("waiting");
    v.tick(0.05); // the video creeps on while the tracks hold
    v.readyState = 4; v.emit("playing");
  }
  assert.deepEqual(tracks.map((t) => t.seeks), [0, 0]);
  assert.ok(tracks.every((t) => !t.paused), "playing resumes them");
  // Buffering: no drift correction until the video plays steadily again.
  for (const t of tracks) t._t = 0;
  v.readyState = 2;
  timers.advance(5000);
  assert.deepEqual(tracks.map((t) => t.seeks), [0, 0]);
  v.readyState = 4;
  timers.advance(1000);
  assert.deepEqual(tracks.map((t) => t.seeks), [1, 1]);
  s.dispose();
  assert.equal(v.writes, 0);
});

test("drift waits while any player is still seeking", () => {
  const timers = fakeTimers();
  const v = Object.assign(fakeVideo(), { paused: false, _t: 100 });
  const late = fakeTrack(90);
  const busy = Object.assign(fakeTrack(100), { seeking: true });
  new TrackSync(v, () => [late, busy], { timers });
  timers.advance(5000);
  assert.equal(late.seeks, 0);
  busy.seeking = false;
  timers.advance(1000);
  assert.equal(late.seeks, 1);
});

function stubMedia() {
  const el = { src: "x", released: false, pause() {}, removeAttribute(n) { if (n === "src") el.src = ""; }, load() { el.released = el.src === ""; }, remove() {} };
  return el;
}

test("repeated track switches keep the element count bounded", () => {
  const made = [];
  const pool = new MediaPool((t) => { const el = stubMedia(t); made.push(el); return el; });
  const base = livePoolElements();
  const choices = [[1], [2], [1, 2], [3], [1, 2, 3], [], [1], [0, 3], [2]];
  for (let i = 0; i < 400; i++) {
    const want = choices[i % choices.length];
    pool.sync(want);
    assert.equal(pool.all().length, want.length);
    assert.ok(livePoolElements() - base <= 4, `live ${livePoolElements() - base}`);
  }
  pool.releaseAll();
  assert.equal(livePoolElements(), base);
  // Every element let go was stopped and its stream dropped.
  assert.ok(made.every((el) => el.released));
});

// Keys of the elements rendered between two markers of a source file.
async function keysBetween(file, from, to) {
  const { readFileSync } = await import("node:fs");
  const src = readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8");
  const start = src.indexOf(from);
  const end = src.indexOf(to, start);
  assert.ok(start >= 0 && end > start, `${file}: markers not found`);
  const part = src.slice(start, end);
  return { part, keys: [...part.matchAll(/<(\w+)[^>]*?\bkey=\{([^}]+)\}/gs)].map((m) => m[2].trim()) };
}

test("the match player's video and track audio never share a React key", async () => {
  // Siblings with one key made React leave a stray full-match <video> behind on
  // every mixer change (hundreds of decoders, tens of GB in the WebView).
  const { keys } = await keysBetween("MatchView.tsx", 'className="st-mv-player"', 'className="mv-side"');
  assert.ok(keys.length >= 2, `keys ${keys}`);
  assert.equal(new Set(keys).size, keys.length, `duplicate keys: ${keys.join(" | ")}`);
});

test("the editor plays its tracks through TrackAudio, keyed apart from its video", async () => {
  // The editor used to render one <audio> per track, each streaming the whole
  // recording and nudged by a rAF loop that seeked them every drift.
  const { part, keys } = await keysBetween("App.tsx", 'className="player-wrap"', 'className="export-panel"');
  assert.match(part, /<TrackAudio\b/);
  assert.doesNotMatch(part, /<audio\b/);
  assert.ok(keys.length >= 2, `keys ${keys}`);
  assert.equal(new Set(keys).size, keys.length, `duplicate keys: ${keys.join(" | ")}`);
});
