import { CAPTURE_SCENARIOS } from "./capture-scenarios";
import { useEffect, useState } from "react";
import { invoke, listen } from "./tauri-shim";
import { formatDate } from "./format-date";
type Event = {
  at: number;
  kind: string;
  game: string | null;
  message: string;
  render_lag_pct: number;
  encoder_lag_pct: number;
};
export function CaptureHistory() {
  const [events, setEvents] = useState<Event[]>([]),
    [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    let off: (() => void) | undefined;
    const load = () =>
      invoke<Event[]>("capture_history")
        .then((data) => {
          if (live) {
            setEvents(data ?? []);
            setError("");
          }
        })
        .catch((e) => {
          if (live) setError(String(e));
        });
    void load();
    void listen("capture-history-changed", () => void load()).then((fn) => {
      if (live) off = fn;
      else fn();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);
  return (
    <details className="health-details">
      <summary>Recording history · {events.length} events</summary>
      <p className="field-hint">
        The latest 200 recording events stay on this computer, including
        recoveries and dropped-frame warnings.
      </p>
      {error && <p role="alert">Could not load history: {error}</p>}
      {!events.length && !error && <p>No recording events yet.</p>}
      <p className="field-hint">
        Use Test my setup to verify each scenario on your games and hardware.
      </p>
      <dl className="scenario-history">
        {CAPTURE_SCENARIOS.map((s) => {
          const event = events.find(
            (e) =>
              e.kind === "manual-check" && e.message.startsWith(s.label + ":"),
          );
          return (
            <div key={s.id}>
              <dt>{s.label}</dt>
              <dd>
                {event
                  ? "Verified " +
                    formatDate(event.at, {
                      month: "short",
                      day: "numeric",
                      hour: "2-digit",
                      minute: "2-digit",
                    })
                  : "Not yet verified"}
              </dd>
            </div>
          );
        })}
      </dl>
      <ol className="capture-history">
        {events.map((e, i) => (
          <li key={e.at + "-" + i}>
            <time dateTime={new Date(e.at).toISOString()}>
              {formatDate(e.at, {
                month: "short",
                day: "numeric",
                hour: "2-digit",
                minute: "2-digit",
                second: "2-digit",
              })}
            </time>
            <div>
              <strong>{e.message}</strong>
              {e.game && <span>{e.game}</span>}
              {(e.render_lag_pct > 0 || e.encoder_lag_pct > 0) && (
                <small>
                  Render dropped {e.render_lag_pct.toFixed(1)}% · Encoder
                  dropped {e.encoder_lag_pct.toFixed(1)}%
                </small>
              )}
            </div>
          </li>
        ))}
      </ol>
    </details>
  );
}
