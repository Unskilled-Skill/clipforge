import { performance } from "node:perf_hooks";
import { buildLibraryGroups } from "../src/library-model.ts";
const results = [];
for (const count of [1000, 10000]) {
  const clips = Array.from({ length: count }, (_, i) => ({
    name: "cs2 " + i + ".mp4",
    path: "D:/Clips/" + i + ".mp4",
    modified_ms: Date.now() - i * 60000,
    size_bytes: 1e7,
  }));
  const samples = [];
  let groups;
  for (let run = 0; run < 7; run++) {
    const start = performance.now();
    groups = buildLibraryGroups(clips, clips, "newest", {}, {}, {});
    if (run > 1) samples.push(performance.now() - start);
  }
  results.push({
    clips: count,
    groups: groups.length,
    medianMs: +samples.sort((a, b) => a - b)[2].toFixed(2),
    worstMs: +Math.max(...samples).toFixed(2),
  });
}
console.log(JSON.stringify({ node: process.version, results }, null, 2));
