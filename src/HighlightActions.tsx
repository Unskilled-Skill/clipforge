import { useState } from "react";
import { PencilSimple, X } from "@phosphor-icons/react";
import type { MatchClip } from "./MatchView";
import {
  checkedRange,
  formatClipTime,
  parseClipTime,
} from "./highlight-curation";
export function HighlightActions({
  clip,
  sourceDuration,
  onAdjust,
  onDismiss,
}: {
  clip: MatchClip;
  sourceDuration: number;
  onAdjust: (c: MatchClip, r: [number, number]) => void;
  onDismiss: (c: MatchClip) => void;
}) {
  const [start, setStart] = useState(formatClipTime(clip.range?.[0] ?? 0)),
    [end, setEnd] = useState(
      formatClipTime(clip.range?.[1] ?? (clip.end - clip.start) / 1000),
    ),
    [error, setError] = useState(""),
    [open, setOpen] = useState(false);
  if (clip.full) return null;
  const save = () => {
    try {
      const s = parseClipTime(start),
        e = parseClipTime(end);
      if (Number.isNaN(s) || Number.isNaN(e))
        throw new Error("Use m:ss.s (0:35.8) or seconds (35.8).");
      // The shown end is rounded to 0.1 s, so it can sit just past the end.
      const r = checkedRange(
        s,
        e > sourceDuration && e - sourceDuration <= 0.05 ? sourceDuration : e,
        sourceDuration,
      );
      onAdjust(clip, r);
      setStart(formatClipTime(r[0]));
      setEnd(formatClipTime(r[1]));
      setError("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };
  return (
    <details className="highlight-actions" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary aria-label={open ? "Close highlight editor" : "Edit highlight"} title={open ? "Close" : "Edit highlight"}>
        {open ? <X size={13} /> : <PencilSimple size={13} />}
      </summary>
      <div>
        <p
          className="highlight-caption"
          title="Start and end are positions in the full recording this highlight comes from."
        >
          Recording time, 0:00.0 to {formatClipTime(sourceDuration)}
        </p>
        <div className="highlight-range">
        <label>
          Start
          <input
            aria-label="Highlight start, m:ss.s or seconds"
            inputMode="decimal"
            placeholder="0:00.0"
            value={start}
            onChange={(e) => setStart(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && save()}
          />
        </label>
        <label>
          End
          <input
            aria-label="Highlight end, m:ss.s or seconds"
            inputMode="decimal"
            placeholder="0:30.0"
            value={end}
            onChange={(e) => setEnd(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && save()}
          />
        </label>
        </div>
        <button className="st-ghost" onClick={save}>
          Save
        </button>
        <button
          className="st-ghost"
          title="Hides this highlight. Your recording stays in the library."
          onClick={() => onDismiss(clip)}
        >
          Hide highlight
        </button>
        {error && <p role="alert">{error}</p>}
      </div>
    </details>
  );
}
