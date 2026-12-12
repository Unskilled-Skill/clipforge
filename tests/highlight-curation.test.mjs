import test from "node:test";
import assert from "node:assert/strict";
import {
  checkedRange,
  curateClip,
  formatClipTime,
  parseClipTime,
  highlightKey,
  readDecisions,
} from "../src/highlight-curation.ts";
const clip = {
  id: "highlight-1",
  clip: { path: "source.mp4" },
  start: 110000,
  end: 120000,
  range: [10, 20],
  markerTimes: [1, 6, 9],
};
test("curated boundaries keep their source origin and move markers into the new range", () => {
  const result = curateClip(clip, { range: [12, 18] });
  assert.deepEqual(result.range, [12, 18]);
  assert.equal(result.start, 112000);
  assert.equal(result.end, 118000);
  assert.deepEqual(result.markerTimes, [4]);
  assert.equal(clip.start, 110000);
  assert.equal(highlightKey(clip), "highlight-1");
  assert.equal(
    curateClip({ ...clip, full: true }, { range: [12, 18] }).start,
    110000,
  );
});
test("boundary validation rejects empty, reversed, infinite and out-of-source ranges", () => {
  for (const [s, e, d] of [
    [0, 0, 10],
    [5, 2, 10],
    [-1, 4, 10],
    [0, 11, 10],
    [NaN, 5, 10],
    [0, Infinity, 10],
  ])
    assert.throws(() => checkedRange(s, e, d));
  assert.deepEqual(checkedRange(0, 1, 10), [0, 1]);
});
test("invalid saved choices are ignored and dismissal can be restored without losing a trim", () => {
  assert.deepEqual(readDecisions("null"), {});
  assert.deepEqual(readDecisions("{broken"), {});
  const decisions = readDecisions(
    JSON.stringify({
      good: { dismissed: true, range: [12, 18] },
      bad: { range: [2, -1] },
      bad2: { dismissed: "yes" },
    }),
  );
  assert.deepEqual(Object.keys(decisions), ["good"]);
  const restored = { ...decisions.good, dismissed: false };
  assert.deepEqual(restored.range, [12, 18]);
  assert.equal(restored.dismissed, false);
});

test("clip times format as m:ss.s rounded to a tenth", () => {
  assert.equal(formatClipTime(0), "0:00.0");
  assert.equal(formatClipTime(35.822266), "0:35.8");
  assert.equal(formatClipTime(59.96), "1:00.0");
  assert.equal(formatClipTime(125.04), "2:05.0");
  assert.equal(formatClipTime(3725.5), "62:05.5");
});
test("clip times parse from m:ss.s, h:mm:ss or plain seconds", () => {
  assert.equal(parseClipTime("35.8"), 35.8);
  assert.equal(parseClipTime(" 0:35.8 "), 35.8);
  assert.equal(parseClipTime("2:05"), 125);
  assert.equal(parseClipTime("1:02:05.5"), 3725.5);
  assert.equal(parseClipTime(formatClipTime(35.822266)), 35.8);
  for (const bad of ["", "abc", "1:", ":5", "1:75", "-3", "1:2:3:4", "1e3"])
    assert.ok(Number.isNaN(parseClipTime(bad)), bad);
});
