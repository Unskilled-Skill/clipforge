// Plays chosen audio tracks of a recording alongside its video: one hidden
// <audio> per heard track, kept in step with the video (the one clock: nothing
// here ever seeks it). While this is mounted the video itself is muted, so
// nothing plays twice; muting holds across source changes, where the video's
// own track list reloads with its default track enabled again.
//
// Each element plays that track's own small file (extract_audio_tracks:
// stream-copied once into .thumbs). Pointing them at the recording itself made
// every heard track one more reader of a multi-GB video file, seeking with the
// video: the reads starved the video and the WebView buffered gigabytes.
// Should extraction fail, they fall back to the recording, soloed to their
// stream (WebView2 plays one of a file's tracks at a time).
//
// Only heard tracks get an element. Callers
// mount this only for mixes the video can't play itself (see trackPlayback):
// the mix alone, at any volume, is the video's own default track.
//
// The elements are made here, not rendered: a MediaPool owns them, so each
// track has exactly one element for the life of this component and every one
// is stopped and its stream dropped on unmount. (Rendered elements were
// reached through React refs, which are already null when effect cleanups
// run: unmounted elements were never paused or released.)

import { useEffect, useRef, useState, type RefObject } from "react";
import { convertFileSrc, invoke } from "./tauri-shim";
import { playerLog, watchVideo } from "./player-diag";
import { Booster, MediaPool, TrackSync, clampBoost, livePoolElements } from "./track-playback";

export type TrackPrep = "preparing" | "ready" | "fallback";

type TrackList = { length: number; [i: number]: { enabled: boolean } };
export const tracksOf = (el: HTMLMediaElement | null) => (el as unknown as { audioTracks?: TrackList } | null)?.audioTracks;

export function TrackAudio({ video, path, tracks, gain, onPrep, videoControls = false }: {
  video: RefObject<HTMLVideoElement | null>;
  path: string;
  /** Stream indices to hear. */
  tracks: number[];
  /** Volume per track, 0-2 (missing: 100%; above 1 boosts through Web Audio). */
  gain?: Record<number, number>;
  /** Track files being made / ready / unavailable (playing off the recording). */
  onPrep?: (prep: TrackPrep) => void;
  /** The video shows its own controls: its volume and mute are the master for
   *  the tracks, so it is silenced by switching its audio tracks off, not by
   *  muting it (a mute the user could undo would play the mix on top). */
  videoControls?: boolean;
}) {
  // Per-track files, or null while they are made; "" = play the recording.
  const [files, setFiles] = useState<string[] | "" | null>(null);
  const onPrepRef = useRef(onPrep);
  onPrepRef.current = onPrep;
  // Elements soloed to their track; until then they stay silent.
  const soloed = useRef(new WeakSet<HTMLAudioElement>());
  const gainRef = useRef(gain);
  gainRef.current = gain;
  const pool = useRef<MediaPool<HTMLAudioElement> | null>(null);
  // Boosts past 100%: one Web Audio graph per element, built on first boost.
  const boost = useRef(new Booster<HTMLAudioElement>(undefined, (msg) => playerLog("audio", msg)));
  const sync = useRef<TrackSync<HTMLAudioElement> | null>(null);
  const unwatch = useRef(new Map<HTMLAudioElement, () => void>());

  function applyVolumes() {
    const v = video.current;
    const master = videoControls && v ? (v.muted ? 0 : v.volume) : 1;
    for (const [track, el] of pool.current?.entries() ?? []) {
      boost.current.set(el, soloed.current.has(el) ? clampBoost(gainRef.current?.[track]) * master : 0);
    }
  }
  // Drop the graphs of elements the pool let go.
  function releaseGone() {
    const live = new Set(pool.current?.all() ?? []);
    boost.current.releaseWhere((el) => !live.has(el));
    for (const [el, off] of unwatch.current) if (!live.has(el)) { off(); unwatch.current.delete(el); }
  }

  // The video stays silent while this plays its tracks.
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    if (!videoControls || !tracksOf(v)) {
      v.muted = true;
      return () => { v.muted = false; };
    }
    // Its own tracks off (again after a reload re-enables the default one);
    // its volume and mute drive the tracks.
    const silence = () => { const list = tracksOf(v); if (list) for (let k = 0; k < list.length; k++) list[k].enabled = false; };
    const master = () => applyVolumes();
    silence();
    v.addEventListener("loadedmetadata", silence);
    v.addEventListener("volumechange", master);
    return () => {
      v.removeEventListener("loadedmetadata", silence);
      v.removeEventListener("volumechange", master);
      const list = tracksOf(v);
      if (list) for (let k = 0; k < list.length; k++) list[k].enabled = k === 0;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [video, path, videoControls]);

  // The track files: made once per recording (cached in .thumbs after that).
  useEffect(() => {
    let live = true;
    setFiles(null);
    onPrepRef.current?.("preparing");
    const started = performance.now();
    invoke<string[]>("extract_audio_tracks", { input: path })
      .then((out) => {
        if (!live) return;
        playerLog("audio", `track files ready: ${out.length} in ${Math.round(performance.now() - started)} ms`);
        setFiles(out);
        onPrepRef.current?.("ready");
      })
      .catch((e) => {
        if (!live) return;
        playerLog("audio", `track files unavailable, playing off the recording: ${String(e).slice(0, 300)}`);
        setFiles("");
        onPrepRef.current?.("fallback");
      });
    return () => { live = false; };
  }, [path]);

  // One pool per recording and source; everything in it is released on the way out.
  useEffect(() => {
    if (files === null) return;
    const whole = convertFileSrc(path);
    const p = new MediaPool<HTMLAudioElement>((track) => {
      const el = document.createElement("audio");
      el.preload = "auto";
      // CORS, or a boost through Web Audio would play silence.
      el.crossOrigin = "anonymous";
      el.volume = 0;
      const own = files ? files[track] : undefined;
      el.addEventListener("loadedmetadata", () => (own ? ready(el, track) : solo(el, track)), { once: true });
      el.addEventListener("error", () => playerLog("audio", `track ${track} error ${el.error?.code}: ${el.error?.message ?? ""}`));
      el.src = own ? convertFileSrc(own) : whole;
      unwatch.current.set(el, watchVideo(el, `audio ${track}`));
      return el;
    });
    pool.current = p;
    // The heard tracks, in this pool.
    p.sync(heardRef.current);
    applyVolumes();
    logCounts("pool");
    return () => {
      p.releaseAll();
      if (pool.current === p) pool.current = null;
      releaseGone();
      logCounts("released");
    };
  }, [path, files]);

  // Heard tracks → elements (made once per track, released when unheard).
  const trackKey = [...new Set(tracks)].sort((a, b) => a - b).join(",");
  const heardRef = useRef<number[]>([]);
  heardRef.current = trackKey ? trackKey.split(",").map(Number) : [];
  useEffect(() => {
    playerLog("audio", `tracks [${trackKey}] of ${path.split(/[\\/]/).pop()}`);
    pool.current?.sync(heardRef.current);
    releaseGone();
    applyVolumes();
    logCounts("tracks");
  }, [trackKey, path]);

  // Live counts, so a leak shows in the log: this pool, every pool, graphs.
  function logCounts(why: string) {
    playerLog("audio", `${why}: pool ${pool.current?.all().length ?? 0}, live elements ${livePoolElements()}, boost graphs ${boost.current.size}, videos on page ${document.querySelectorAll("video").length}`);
  }
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(applyVolumes);

  function solo(el: HTMLAudioElement, track: number) {
    if (!pool.current?.has(track) || pool.current.get(track) !== el) return; // released meanwhile
    const list = tracksOf(el);
    if (!list || list.length <= track) { playerLog("audio", `track ${track}: no such track (${list?.length ?? "no API"})`); return; }
    for (let k = 0; k < list.length; k++) list[k].enabled = k === track;
    ready(el, track);
  }

  /** Loaded (and soloed, off the recording): audible and in step. */
  function ready(el: HTMLAudioElement, track: number) {
    if (!pool.current?.has(track) || pool.current.get(track) !== el) return; // released meanwhile
    soloed.current.add(el);
    applyVolumes();
    sync.current?.join(el);
  }

  // Follow the video (the one clock; nothing here ever seeks it): play,
  // pause, speed, seeks once a drag settles, drift past tolerance.
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    const s = new TrackSync<HTMLAudioElement>(v, () => pool.current?.all() ?? [], { log: (msg) => playerLog("audio", msg) });
    sync.current = s;
    // The video stuck waiting while tracks play: log everyone's state, so a
    // stall can be told apart (read contention, a dead track, decode).
    let waitingSince = 0;
    const onWaiting = () => { waitingSince = performance.now(); };
    const onGoing = () => { waitingSince = 0; };
    const watchdog = setInterval(() => {
      if (!waitingSince || performance.now() - waitingSince < 5000) return;
      waitingSince = performance.now();
      const players = (pool.current?.entries() ?? []).map(([t, el]) => `${t}:t=${el.currentTime.toFixed(2)} rs=${el.readyState} ns=${el.networkState}${el.paused ? " paused" : ""}${el.seeking ? " seeking" : ""}`);
      playerLog("audio", `video stuck waiting 5s+ at t=${v.currentTime.toFixed(2)} rs=${v.readyState} ns=${v.networkState}; tracks ${players.join(", ") || "none"}; boosted ${boost.current.size}`);
    }, 1000);
    v.addEventListener("waiting", onWaiting);
    v.addEventListener("playing", onGoing);
    v.addEventListener("seeking", onGoing);
    v.addEventListener("pause", onGoing);
    const resume = () => boost.current.resume();
    v.addEventListener("play", resume);
    return () => {
      v.removeEventListener("waiting", onWaiting);
      v.removeEventListener("playing", onGoing);
      v.removeEventListener("seeking", onGoing);
      v.removeEventListener("pause", onGoing);
      v.removeEventListener("play", resume);
      clearInterval(watchdog);
      s.dispose();
      if (sync.current === s) sync.current = null;
    };
  }, [video, path]);

  return null;
}
