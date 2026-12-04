import test from "node:test";
import assert from "node:assert/strict";
import { ExportQueue } from "../src/export-queue.ts";
const spec = {
  kind: "discord",
  input: "a.mp4",
  start: 1,
  end: 5,
  targetMb: 10,
  audioTracks: [[1, 0.5]],
  outputDir: "D:/out",
};
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((a, b) => {
    resolve = a;
    reject = b;
  });
  return { promise, resolve, reject };
};
const tick = () => new Promise((r) => setImmediate(r));
test("exports run serially from immutable selection snapshots with isolated progress", async () => {
  const runs = [],
    pending = [];
  const queue = new ExportQueue(
    (request) => {
      runs.push(request);
      const d = deferred();
      pending.push(d);
      return d.promise;
    },
    async () => {},
  );
  const source = structuredClone(spec);
  const a = queue.enqueue("A", source);
  source.audioTracks[0][1] = 1;
  const b = queue.enqueue("B", spec);
  assert.equal(runs.length, 1);
  assert.equal(runs[0].audioTracks[0][1], 0.5);
  queue.progress(b, 80);
  assert.equal(queue.snapshot()[1].progress, 0);
  queue.progress(a, 120);
  assert.equal(queue.snapshot()[0].progress, 99);
  pending[0].resolve("a-out");
  await tick();
  assert.equal(runs.length, 2);
  assert.equal(queue.snapshot()[0].status, "succeeded");
  pending[1].resolve("b-out");
  await tick();
  assert.equal(queue.snapshot()[1].progress, 100);
});
test("cancelling queued and running jobs cleans up and allows later work", async () => {
  const d = deferred();
  let stopped;
  const queue = new ExportQueue(
    () => d.promise,
    async (id) => {
      stopped = id;
      d.reject("Export cancelled");
    },
  );
  const a = queue.enqueue("A", spec),
    b = queue.enqueue("B", spec);
  await queue.cancel(b);
  assert.equal(queue.snapshot()[1].status, "cancelled");
  await queue.cancel(a);
  await tick();
  assert.equal(stopped, a);
  assert.equal(queue.snapshot()[0].status, "cancelled");
  queue.clearFinished();
  assert.deepEqual(queue.snapshot(), []);
});
test("failure does not stop the queue and retry takes a new destination", async () => {
  const runs = [];
  const queue = new ExportQueue(
    async (request) => {
      runs.push(request);
      if (runs.length === 1) throw Error("disk full");
      return "result";
    },
    async () => {},
  );
  const a = queue.enqueue("A", spec);
  queue.enqueue("B", spec);
  await tick();
  assert.deepEqual(
    queue.snapshot().map((j) => j.status),
    ["failed", "succeeded"],
  );
  const retry = queue.retry(a, "E:/exports");
  await tick();
  assert.notEqual(retry, a);
  assert.equal(runs[2].outputDir, "E:/exports");
  assert.equal(queue.snapshot()[2].status, "succeeded");
});
test("restart never silently resumes work and corrupt persisted records are ignored", async () => {
  let stored;
  const storage = {
    getItem: () =>
      JSON.stringify([
        {
          id: "old",
          label: "Old",
          created: 10,
          progress: 3,
          status: "running",
          spec,
        },
        { id: "bad", spec: { outputDir: "x" } },
      ]),
    setItem: (k, v) => {
      stored = v;
    },
  };
  let run = 0;
  const queue = new ExportQueue(
    async () => {
      run++;
      return "done";
    },
    async () => {},
    storage,
  );
  assert.equal(queue.snapshot().length, 1);
  assert.equal(queue.snapshot()[0].status, "interrupted");
  assert.equal(run, 0);
  queue.retry("old");
  await tick();
  assert.equal(run, 1);
  assert.equal(JSON.parse(stored).length, 2);
});
test("failed cancellation reports the error and keeps the active job", async () => {
  const d = deferred();
  const queue = new ExportQueue(
    () => d.promise,
    async () => {
      throw Error("unavailable");
    },
  );
  const id = queue.enqueue("A", spec);
  await queue.cancel(id);
  assert.equal(queue.snapshot()[0].status, "running");
  assert.match(queue.snapshot()[0].error, /Could not cancel/);
  d.resolve("result");
  await tick();
  assert.equal(queue.snapshot()[0].status, "succeeded");
});

test("full-length montage segments survive restart and can be retried", async () => {
  const storage = {
    getItem: () =>
      JSON.stringify([
        {
          id: "montage",
          label: "Montage",
          created: 10,
          progress: 0,
          status: "queued",
          spec: {
            kind: "montage",
            outputDir: "D:/out",
            inputs: [
              { path: "a", start: 0, end: 0 },
              { path: "b", start: 0, end: 0 },
            ],
          },
        },
      ]),
    setItem: () => {},
  };
  const q = new ExportQueue(
    async () => "out",
    async () => {},
    storage,
  );
  assert.equal(q.snapshot()[0].status, "interrupted");
  q.retry("montage");
  await tick();
  assert.equal(q.snapshot()[1].status, "succeeded");
});
