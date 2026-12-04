import { useState } from "react";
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
    [error, setError] = useState("");
  if (clip.full) return null;
  return (
    <details className="highlight-actions">
      <summary>Edit highlight</summary>
      <div>
        <label>
          Start (seconds)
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
          End (seconds)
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
          Save boundaries
        </button>
        <button className="st-ghost" onClick={() => onDismiss(clip)}>
          Dismiss detection
        </button>
        <small>
          Hides this highlight. Your recording stays in the library.
        </small>
        {error && <p role="alert">{error}</p>}
      </div>
    </details>
  );
}
