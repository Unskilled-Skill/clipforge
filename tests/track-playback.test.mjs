import { test } from "node:test";
import assert from "node:assert/strict";
import { clampGain, clampBoost, trackPlayback, MediaPool, Booster, MAX_GAIN } from "../src/track-playback.ts";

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
