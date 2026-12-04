export type ExportSpec = {
  kind: "discord" | "montage";
  input?: string;
  inputs?: { path: string; start: number; end: number }[];
  start?: number;
  end?: number;
  targetMb?: number;
  audioTracks?: number[][];
  outputDir: string;
};
export type ExportJob = {
  id: string;
  label: string;
  spec: ExportSpec;
  status:
    | "queued"
    | "running"
    | "cancelling"
    | "succeeded"
    | "failed"
    | "cancelled"
    | "interrupted";
  progress: number;
  output?: string;
  error?: string;
  created: number;
};
type Storage = {
  getItem(k: string): string | null;
  setItem(k: string, v: string): void;
};
const active = ["queued", "running", "cancelling"];
function validJob(j: any): j is ExportJob {
  const spec = j?.spec;
  return (
    !!j &&
    typeof j.id === "string" &&
    typeof j.label === "string" &&
    Number.isFinite(j.created) &&
    Number.isFinite(j.progress) &&
    [...active, "succeeded", "failed", "cancelled", "interrupted"].includes(
      j.status,
    ) &&
    spec &&
    typeof spec.outputDir === "string" &&
    (spec.kind === "discord"
      ? typeof spec.input === "string" &&
        [spec.start, spec.end, spec.targetMb].every(Number.isFinite)
      : spec.kind === "montage" &&
        Array.isArray(spec.inputs) &&
        spec.inputs.length > 0 &&
        spec.inputs.every(
          (x: any) =>
            typeof x.path === "string" &&
            Number.isFinite(x.start) &&
            Number.isFinite(x.end) &&
            x.start >= 0 &&
            (x.end === 0 || x.end > x.start),
        ))
  );
}
export class ExportQueue {
  private jobs: ExportJob[] = [];
  private listeners = new Set<() => void>();
  private busy = false;
  private run: (spec: ExportSpec & { id: string }) => Promise<string>;
  private stop: (id: string) => Promise<unknown>;
  private storage?: Storage;
  constructor(
    run: (spec: ExportSpec & { id: string }) => Promise<string>,
    stop: (id: string) => Promise<unknown>,
    storage?: Storage,
  ) {
    this.run = run;
    this.stop = stop;
    this.storage = storage;
    try {
      const data = JSON.parse(storage?.getItem("clipforge.exportJobs") ?? "[]");
      if (Array.isArray(data))
        this.jobs = data
          .filter(validJob)
          .slice(-200)
          .map((j) => ({
            ...j,
            status: ["queued", "running", "cancelling"].includes(j.status)
              ? "interrupted"
              : j.status,
          }));
    } catch {
      /* corrupt storage must not prevent exporting */
    }
  }
  snapshot = () => this.jobs;
  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };
  private changed() {
    this.jobs = [...this.jobs];
    try {
      this.storage?.setItem("clipforge.exportJobs", JSON.stringify(this.jobs));
    } catch {}
    this.listeners.forEach((fn) => fn());
  }
  enqueue(label: string, spec: ExportSpec) {
    if (
      this.jobs.filter((j) =>
        ["queued", "running", "cancelling"].includes(j.status),
      ).length >= 100
    )
      throw new Error("The queue is full. Wait for exports to finish.");
    const id = crypto.randomUUID();
    while (this.jobs.length >= 200) {
      const i = this.jobs.findIndex(
        (j) => !["queued", "running", "cancelling"].includes(j.status),
      );
      if (i < 0) break;
      this.jobs.splice(i, 1);
    }
    this.jobs = [
      ...this.jobs,
      {
        id,
        label,
        spec: structuredClone(spec),
        status: "queued",
        progress: 0,
        created: Date.now(),
      },
    ];
    this.changed();
    void this.pump();
    return id;
  }
  progress(id: string, pct: number) {
    const j = this.jobs.find((j) => j.id === id);
    if (j?.status === "running" && Number.isFinite(pct)) {
      j.progress = Math.min(99, Math.max(0, pct));
      this.changed();
    }
  }
  async cancel(id: string) {
    const j = this.jobs.find((j) => j.id === id);
    if (!j) return;
    if (j.status === "queued") {
      j.status = "cancelled";
      this.changed();
      return;
    }
    if (j.status !== "running") return;
    j.status = "cancelling";
    this.changed();
    try {
      await this.stop(id);
    } catch (e) {
      if (j.status === "cancelling") {
        j.status = "running";
        j.error = "Could not cancel: " + String(e);
        this.changed();
      }
    }
  }
  retry(id: string, destination?: string) {
    const j = this.jobs.find((j) => j.id === id);
    if (!j || !["failed", "interrupted", "cancelled"].includes(j.status))
      return;
    return this.enqueue(j.label, {
      ...j.spec,
      outputDir: destination || j.spec.outputDir,
    });
  }
  clearFinished() {
    this.jobs = this.jobs.filter((j) =>
      ["queued", "running", "cancelling"].includes(j.status),
    );
    this.changed();
  }
  private async pump() {
    if (this.busy) return;
    this.busy = true;
    try {
      for (;;) {
        const j = this.jobs.find((j) => j.status === "queued");
        if (!j) break;
        j.status = "running";
        this.changed();
        try {
          j.output = await this.run({ ...structuredClone(j.spec), id: j.id });
          j.status = "succeeded";
          j.progress = 100;
          j.error = undefined;
        } catch (e) {
          j.status =
            (j as ExportJob).status === "cancelling" ||
            String(e).includes("Export cancelled")
              ? "cancelled"
              : "failed";
          j.error = j.status === "failed" ? String(e) : undefined;
        }
        this.changed();
      }
    } finally {
      this.busy = false;
    }
  }
}
