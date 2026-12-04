import test from "node:test";
import assert from "node:assert/strict";
import { tableWindow } from "../src/table-window.ts";
test("a 10000-row list renders a bounded viewport including overscan", () => {
  const offsets = Array.from({ length: 10001 }, (_, i) => i * 64);
  for (const top of [0, 500, 320000, 639900]) {
    const { first, last } = tableWindow(offsets, top, 800);
    assert.ok(last - first <= 40);
    assert.ok(first >= 0);
    assert.ok(last <= 10000);
    assert.ok(last >= first);
    assert.ok(offsets[first] <= top);
  }
});
test("empty and past-end viewports stay bounded", () => {
  assert.deepEqual(tableWindow([0], 0, 800), { first: 0, last: 0 });
  assert.deepEqual(tableWindow([0, 38, 102, 140], 10000, 800), {
    first: 0,
    last: 3,
  });
  assert.deepEqual(tableWindow([0, 38, 102, 140], 40, 40, 0), {
    first: 1,
    last: 2,
  });
});
