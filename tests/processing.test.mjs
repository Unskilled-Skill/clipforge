import test from "node:test";
import assert from "node:assert/strict";
import { processingIndex, processingLabel, processingSummary } from "../src/processing.ts";

const jobs = [
  { id: 1, path: "C:/Clips/Hunger Session 2026-12-04 12-21-29.mp4", label: "Finishing full match" },
  { id: 2, path: "C:/Clips/Hunger 2K 2026-12-04 12-21-29 (1).mp4", label: "Cutting highlight" },
];

test("a clip being written is found regardless of slash style or case", () => {
  const index = processingIndex(jobs);
  assert.equal(processingLabel(index, "c:\\clips\\hunger session 2026-12-04 12-21-29.mp4"), "Finishing full match");
  assert.equal(processingLabel(index, "C:/Clips/Other.mp4"), undefined);
});

test("the status line names the first job and counts the rest", () => {
  assert.equal(processingSummary([]), "");
  assert.equal(processingSummary(jobs), "Finishing full match: Hunger Session 2026-12-04 12-21-29 (+1 more)…");
  assert.equal(processingSummary(jobs.slice(1)), "Cutting highlight: Hunger 2K 2026-12-04 12-21-29 (1)…");
});
