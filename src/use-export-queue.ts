import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ExportQueue } from "./export-queue";
import { invoke, listen } from "./tauri-shim";
export function useExportQueue() {
  const ref = useRef<ExportQueue | null>(null);
  if (!ref.current) {
    let storage: Storage | undefined;
    try {
      storage = localStorage;
    } catch {}
    ref.current = new ExportQueue(
      (request) => invoke<string>("render_export_job", { request }),
      (id) => invoke("cancel_export_job", { id }),
      storage,
    );
  }
  const queue = ref.current;
  const jobs = useSyncExternalStore(queue.subscribe, queue.snapshot);
  const [open, setOpen] = useState(false);
  const [destination, setDestination] = useState(() => {
    try {
      return localStorage.getItem("clipforge.exportDestination") ?? "";
    } catch {
      return "";
    }
  });
  const chooseDestination = (path: string) => {
    setDestination(path);
    try {
      localStorage.setItem("clipforge.exportDestination", path);
    } catch {}
  };
  useEffect(() => {
    let alive = true;
    let off: (() => void) | undefined;
    void listen<{ id: string; pct: number }>("export-job-progress", (e) =>
      queue.progress(e.payload.id, e.payload.pct),
    ).then((fn) => {
      if (alive) off = fn;
      else fn();
    });
    return () => {
      alive = false;
      off?.();
    };
  }, [queue]);
  return { queue, jobs, open, setOpen, destination, chooseDestination };
}
