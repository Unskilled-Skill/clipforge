import { test } from "node:test";
import assert from "node:assert/strict";
import { clampGain, trackPlayback, MediaPool } from "../src/track-playback.ts";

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
  assert.deepEqual(trackPlayback(new Set([0]), { 0: 5 }, 4), { mode: "video", volume: 1 });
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
