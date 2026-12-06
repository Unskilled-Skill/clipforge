import { useState } from "react";
import { Export, X } from "@phosphor-icons/react";
import type { ExportQueue, ExportJob } from "./export-queue";
import { invoke, openDialog } from "./tauri-shim";
export function ExportQueuePanel({
  queue,
  jobs,
  destination,
  onDestination,
  onClose,
}: {
  queue: ExportQueue;
  jobs: ExportJob[];
  destination: string;
  onDestination: (p: string) => void;
  onClose: () => void;
}) {
  const [error, setError] = useState("");
  const action = (fn: () => Promise<unknown>) => {
    void fn().catch((e) => setError(String(e)));
  };
  return (
    <section className="work-panel" aria-label="Export queue">
      <header>
        <h2>Exports</h2>
        <button className="modal-close" onClick={onClose} aria-label="Close">
          <X size={16} />
        </button>
      </header>
      <div className="work-destination">
        <span>Destination</span>
        <span title={destination}>{destination || "Clips folder"}</span>
        <button
          className="st-ghost"
          onClick={() =>
            action(async () => {
              const path = await openDialog({
                directory: true,
                multiple: false,
                title: "Export destination",
              });
              if (typeof path === "string") onDestination(path);
            })
          }
        >
          Choose folder
        </button>
      </div>
      <p className="field-hint">
        Jobs run one at a time. Clip exports keep your trim and audio settings.
        Montages use the mixed audio track. Copy a finished export when you need
        it. Retries use the destination shown above.
      </p>
      {error && <p role="alert">{error}</p>}
      {!jobs.length ? (
        <div className="work-empty">
          <Export size={28} weight="light" aria-hidden="true" />
          <strong>No exports yet</strong>
          <span>
            Export a clip from the editor, or select several clips in the
            library to queue them together.
          </span>
          <button className="st-ghost" onClick={onClose}>
            Browse clips
          </button>
        </div>
      ) : (
        <ol className="work-jobs">
          {jobs.map((j) => (
            <li key={j.id}>
              <div>
                <strong>{j.label}</strong>
                <span>
                  {j.status === "interrupted"
                    ? "Interrupted by app restart"
                    : j.status}
                  {j.status === "running"
                    ? " · " + Math.round(j.progress) + "%"
                    : ""}
                </span>
                <small title={j.spec.outputDir}>{j.spec.outputDir}</small>
              </div>
              {j.status === "running" && (
                <progress
                  aria-label={"Export progress for " + j.label}
                  value={j.progress}
                  max={100}
                />
              )}
              {j.error && <p role="alert">{j.error}</p>}
              <div className="work-actions">
                {["queued", "running"].includes(j.status) && (
                  <button
                    className="st-ghost"
                    onClick={() => void queue.cancel(j.id)}
                  >
                    Cancel
                  </button>
                )}
                {["failed", "cancelled", "interrupted"].includes(j.status) && (
                  <button
                    className="st-ghost"
                    onClick={() => {
                      try {
                        queue.retry(j.id, destination);
                      } catch (e) {
                        setError(String(e));
                      }
                    }}
                  >
                    Retry
                  </button>
                )}
                {j.output && (
                  <>
                    <button
                      className="st-ghost"
                      onClick={() =>
                        action(() => invoke("copy_clip", { path: j.output }))
                      }
                    >
                      Copy file
                    </button>
                    <button
                      className="st-ghost"
                      onClick={() =>
                        action(() =>
                          invoke("show_in_folder", { path: j.output }),
                        )
                      }
                    >
                      Show in folder
                    </button>
                  </>
                )}
              </div>
            </li>
          ))}
        </ol>
      )}
      {jobs.length > 0 && (
        <button className="st-ghost" onClick={() => queue.clearFinished()}>
          Clear finished jobs
        </button>
      )}
    </section>
  );
}
