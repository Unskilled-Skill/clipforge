import test from "node:test";
import assert from "node:assert/strict";
import { buildLibraryGroups } from "../src/library-model.ts";
const clip = (name, at) => ({
  name,
  path: "D:/Clips/" + name,
  modified_ms: at,
  size_bytes: 1000000,
});
test("grouping preserves filtered indices and retains every clip in a large library", () => {
  const now = Date.now();
  const clips = Array.from({ length: 10000 }, (_, i) =>
    clip("cs2 " + i + ".mp4", now - i * 60000),
  );
  const groups = buildLibraryGroups(clips, clips, "newest", {}, {}, {});
  const items = groups.flatMap((g) => g.items);
  assert.equal(items.length, 10000);
  assert.equal(new Set(items.map((it) => it.c.path)).size, 10000);
  for (const { c, i } of items) assert.equal(clips[i], c);
  assert.equal(
    groups.filter((g) => g.label).flatMap((g) => g.dayItems).length,
    10000,
  );
});
test("a known match stays together across midnight and an edit follows its source", () => {
  const a = clip(
      "cs2 2026-10-29 00-01-00.mp4",
      new Date("2026-10-29T00:01:00").getTime(),
    ),
    b = clip("cs2 2026-10-28 23-59-00.mp4", a.modified_ms - 120000),
    edit = clip("cs2 2026-10-28 23-59-00_discord.mp4", a.modified_ms + 60000);
  const metadata = Object.fromEntries(
    [a, b].map((c) => [
      c.path,
      {
        is_session: false,
        matches: [{ info: { id: "same-match", game: "cs2", source: "test" } }],
      },
    ]),
  );
  const clips = [edit, a, b];
  const groups = buildLibraryGroups(clips, clips, "newest", {}, metadata, {});
  assert.equal(groups.length, 1);
  assert.deepEqual(new Set(groups[0].items.map((it) => it.c)), new Set(clips));
  const order = groups[0].items.map((it) => it.c);
  assert.equal(order[order.indexOf(b) + 1], edit);
});

test("nested exports stay in the library even when children arrive before parents", () => {
  const a = clip("cs2 sample.mp4", 1000),
    b = clip("cs2 sample_discord.mp4", 2000),
    c = clip("cs2 sample_discord_discord.mp4", 3000);
  const clips = [c, b, a];
  const groups = buildLibraryGroups(clips, clips, "newest", {}, {}, {});
  assert.equal(groups.flatMap((g) => g.items).length, 3);
});
