import { useState } from "react";
import { PencilSimple, X } from "@phosphor-icons/react";
import type { MatchClip } from "./MatchView";
import { checkedRange } from "./highlight-curation";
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
  const [start, setStart] = useState(String(clip.range?.[0] ?? 0)),
    [end, setEnd] = useState(
      String(clip.range?.[1] ?? (clip.end - clip.start) / 1000),
    ),
    [error, setError] = useState(""),
    [open, setOpen] = useState(false);
  if (clip.full) return null;
  return (
    <details className="highlight-actions" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary aria-label={open ? "Close highlight editor" : "Edit highlight"} title={open ? "Close" : "Edit highlight"}>
        {open ? <X size={13} /> : <PencilSimple size={13} />}
      </summary>
      <div>
        <div className="highlight-range">
        <label>
          Start
          <input
            aria-label="Highlight start seconds"
            type="number"
            min={0}
            max={sourceDuration}
            step="0.1"
            value={start}
            onChange={(e) => setStart(e.target.value)}
          />
        </label>
        <label>
          End
          <input
            aria-label="Highlight end seconds"
            type="number"
            min={0}
            max={sourceDuration}
            step="0.1"
            value={end}
            onChange={(e) => setEnd(e.target.value)}
          />
        </label>
        <span>s</span>
        </div>
        <button
          className="st-ghost"
          onClick={() => {
            try {
              onAdjust(
                clip,
                checkedRange(Number(start), Number(end), sourceDuration),
              );
              setError("");
            } catch (e) {
              setError(String(e));
            }
          }}
        >
          Save
        </button>
        <button
          className="st-ghost"
          title="Hides this highlight. Your recording stays in the library."
          onClick={() => onDismiss(clip)}
        >
          Dismiss
        </button>
        {error && <p role="alert">{error}</p>}
      </div>
    </details>
  );
}
