import type { MatchClip } from "./MatchView";
export type Decision = { dismissed?: boolean; range?: [number, number] };
export function readDecisions(raw: string | null): Record<string, Decision> {
  try {
    const data = JSON.parse(raw ?? "{}");
    if (!data || Array.isArray(data) || typeof data !== "object") return {};
    return Object.fromEntries(
      Object.entries(data).filter(
        ([, v]) =>
          v &&
          typeof v === "object" &&
          (!("dismissed" in v) || typeof v.dismissed === "boolean") &&
          (!("range" in v) ||
            (Array.isArray(v.range) &&
              v.range.length === 2 &&
              v.range.every(Number.isFinite) &&
              v.range[0] >= 0 &&
              v.range[1] - v.range[0] >= 0.1)),
      ),
    ) as Record<string, Decision>;
  } catch {
    return {};
  }
}
export const highlightKey = (c: MatchClip) => c.id ?? c.clip.path;
export function checkedRange(
  start: number,
  end: number,
  duration: number,
): [number, number] {
  if (
    ![start, end, duration].every(Number.isFinite) ||
    start < 0 ||
    end > duration ||
    end - start < 0.1
  )
    throw new Error(
      "Choose a range of at least 0.1 seconds inside the source recording.",
    );
  return [start, end];
}
export function curateClip(
  c: MatchClip,
  decision?: Decision,
  sourceDuration?: number,
): MatchClip {
  if (c.full || !decision?.range) return c;
  if (sourceDuration !== undefined) {
    try {
      checkedRange(...decision.range, sourceDuration);
    } catch {
      return c;
    }
  }
  const oldStart = c.range?.[0] ?? 0;
  const [start, end] = decision.range;
  const origin = c.start - oldStart * 1000;
  return {
    ...c,
    range: [start, end],
    start: origin + start * 1000,
    end: origin + end * 1000,
    rounds: c.rounds
      ?.map((r) => ({
        ...r,
        start: r.start + oldStart - start,
        end: r.end + oldStart - start,
      }))
      .filter((r) => r.end >= 0 && r.start <= end - start),
    posterAt: Math.min(1, (start + 0.5) / (sourceDuration ?? end)),
    markerTimes: c.markerTimes
      ?.map((t) => t + oldStart - start)
      .filter((t) => t >= 0 && t <= end - start),
  };
}
/** Seconds as m:ss.s, rounded to a tenth (35.822266 -> "0:35.8"). */
export function formatClipTime(seconds: number): string {
  const tenths = Math.round(Math.max(0, seconds) * 10);
  const m = Math.floor(tenths / 600);
  const s = (tenths % 600) / 10;
  return `${m}:${s.toFixed(1).padStart(4, "0")}`;
}
/** Parses "m:ss.s", "h:mm:ss.s" or plain seconds; NaN when malformed. */
export function parseClipTime(text: string): number {
  const parts = text.trim().split(":");
  if (parts.length > 3 || !parts.every((p) => /^\d+(\.\d*)?$|^\.\d+$/.test(p)))
    return NaN;
  const nums = parts.map(Number);
  if (nums.slice(1).some((n) => n >= 60)) return NaN;
  const total = nums.reduce((acc, n) => acc * 60 + n, 0);
  return Math.round(total * 1000) / 1000;
}
