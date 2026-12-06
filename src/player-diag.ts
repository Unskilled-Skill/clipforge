// Player diagnostics: media events of the match player go to the app log
// (%APPDATA%\com.roche.clipforge\logs\clipforge.log, lines "ui: player ..."),
// so a stall, jump or decode error can be lined up with what the user saw.
// Quiet by default: only state changes and surprises are logged, not ticks.

import { invoke } from "./tauri-shim";

export function playerLog(tag: string, msg: string) {
  const line = `player ${tag}: ${msg}`;
  console.debug(line);
  void invoke("ui_log", { msg: line }).catch(() => {});
}

const fmt = (t: number) => (Number.isFinite(t) ? t.toFixed(2) : String(t));
const state = (v: HTMLMediaElement) => `t=${fmt(v.currentTime)} rs=${v.readyState} ns=${v.networkState}${v.paused ? " paused" : ""}${v.seeking ? " seeking" : ""}`;

/** Log a video's media events; returns a detach function. */
export function watchVideo(v: HTMLVideoElement, name: string): () => void {
  const events = ["loadstart", "loadedmetadata", "emptied", "abort", "stalled", "waiting", "playing", "play", "pause", "seeking", "seeked", "ended", "error"] as const;
  let last = v.currentTime;
  let seekStarted = 0;
  const on = (type: string) => () => {
    let extra = "";
    if (type === "error") extra = ` code=${v.error?.code} ${v.error?.message ?? ""}`;
    if (type === "seeking") seekStarted = performance.now();
    if (type === "seeked") extra = ` took=${Math.round(performance.now() - seekStarted)}ms`;
    if (type === "loadstart") extra = ` src=${decodeURIComponent(v.currentSrc.split("/").pop() ?? "")}`;
    playerLog(name, `${type} ${state(v)}${extra}`);
    last = v.currentTime;
  };
  const handlers = events.map((type) => [type, on(type)] as const);
  // Time that moves on its own by more than a few seconds (no seek): a reload or reset.
  const tick = () => {
    if (!v.seeking && Math.abs(v.currentTime - last) > 3) playerLog(name, `jump ${fmt(last)} -> ${fmt(v.currentTime)} ${state(v)}`);
    last = v.currentTime;
  };
  for (const [type, h] of handlers) v.addEventListener(type, h);
  v.addEventListener("timeupdate", tick);
  playerLog(name, `attached ${state(v)}`);
  return () => {
    for (const [type, h] of handlers) v.removeEventListener(type, h);
    v.removeEventListener("timeupdate", tick);
    playerLog(name, "detached");
  };
}
