// Files the backend is still writing (src-tauri/src/processing.rs). The
// library greys them out and won't open them until their job finishes.

export type ProcessingJob = { id: number; path: string; label: string };

const key = (path: string) => path.replace(/\\/g, "/").toLowerCase();

export function processingIndex(jobs: ProcessingJob[]): Map<string, string> {
  const index = new Map<string, string>();
  for (const job of jobs) if (!index.has(key(job.path))) index.set(key(job.path), job.label);
  return index;
}

export function processingLabel(index: Map<string, string>, path: string): string | undefined {
  return index.get(key(path));
}

function fileTitle(path: string): string {
  return (path.split(/[\\/]/).pop() ?? path).replace(/\.[^.]+$/, "");
}

/** One line for the status bar: what the app is doing right now. */
export function processingSummary(jobs: ProcessingJob[]): string {
  if (jobs.length === 0) return "";
  const [first] = jobs;
  const more = jobs.length - 1;
  return `${first.label}: ${fileTitle(first.path)}${more > 0 ? ` (+${more} more)` : ""}…`;
}

export function blockedMessage(label: string): string {
  return `${label}… it opens when it's ready.`;
}
