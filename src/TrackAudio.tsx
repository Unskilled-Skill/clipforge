// Plays chosen audio tracks of a recording alongside its video: one hidden
// <audio> per heard track, each soloed to its stream (WebView2 plays only one
// of a video's own tracks at a time), kept in step with the video. While this
// is mounted the video itself is muted, so nothing plays twice; muting holds
// across source changes, where the video's own track list reloads with its
// default track enabled again.
//
// Only heard tracks get an element: every element streams the whole file, so
// idle ones would only compete with the video for reads and seeks. Callers
// mount this only for mixes the video can't play itself (see trackPlayback):
// the mix alone, at any volume, is the video's own default track.
//
// The elements are made here, not rendered: a MediaPool owns them, so each
// track has exactly one element for the life of this component and every one
// is stopped and its stream dropped on unmount. (Rendered elements were
// reached through React refs, which are already null when effect cleanups
// run: unmounted elements were never paused or released.)

import { useEffect, useRef, type RefObject } from "react";
import { convertFileSrc } from "./tauri-shim";
import { playerLog } from "./player-diag";
import { Booster, MediaPool } from "./track-playback";

type TrackList = { length: number; [i: number]: { enabled: boolean } };
export const tracksOf = (el: HTMLMediaElement | null) => (el as unknown as { audioTracks?: TrackList } | null)?.audioTracks;

export function TrackAudio({ video, path, tracks, gain }: {
  video: RefObject<HTMLVideoElement | null>;
  path: string;
  /** Stream indices to hear. */
  tracks: number[];
  /** Volume per track, 0-2 (missing: 100%; above 1 boosts through Web Audio). */
  gain?: Record<number, number>;
}) {
  // Elements soloed to their track; until then they stay silent.
  const soloed = useRef(new WeakSet<HTMLAudioElement>());
  const gainRef = useRef(gain);
  gainRef.current = gain;
  const pool = useRef<MediaPool<HTMLAudioElement> | null>(null);
  // Boosts past 100%: one Web Audio graph per element, built on first boost.
  const boost = useRef(new Booster<HTMLAudioElement>());

  function applyVolumes() {
    for (const [track, el] of pool.current?.entries() ?? []) {
      boost.current.set(el, soloed.current.has(el) ? gainRef.current?.[track] : 0);
    }
  }
  // Drop the graphs of elements the pool let go.
  function releaseGone() {
    const live = new Set(pool.current?.all() ?? []);
    boost.current.releaseWhere((el) => !live.has(el));
  }

  // The video stays silent while this plays its tracks.
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    v.muted = true;
    return () => { v.muted = false; };
  }, [video, path]);

  // One pool per recording; everything in it is released on the way out.
  useEffect(() => {
    const src = convertFileSrc(path);
    const p = new MediaPool<HTMLAudioElement>((track) => {
      const el = document.createElement("audio");
      el.preload = "auto";
      // CORS, or a boost through Web Audio would play silence.
      el.crossOrigin = "anonymous";
      el.volume = 0;
      el.addEventListener("loadedmetadata", () => solo(el, track), { once: true });
      el.addEventListener("error", () => playerLog("audio", `track ${track} error ${el.error?.code}: ${el.error?.message ?? ""}`));
      el.src = src;
      return el;
    });
    pool.current = p;
    return () => {
      p.releaseAll();
      if (pool.current === p) pool.current = null;
      releaseGone();
    };
  }, [path]);

  // Heard tracks → elements (made once per track, released when unheard).
  const trackKey = [...new Set(tracks)].sort((a, b) => a - b).join(",");
  useEffect(() => {
    pool.current?.sync(trackKey ? trackKey.split(",").map(Number) : []);
    releaseGone();
    applyVolumes();
  }, [trackKey, path]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(applyVolumes);

  function solo(el: HTMLAudioElement, track: number) {
    if (!pool.current?.has(track) || pool.current.get(track) !== el) return; // released meanwhile
    const list = tracksOf(el);
    if (!list || list.length <= track) { playerLog("audio", `track ${track}: no such track (${list?.length ?? "no API"})`); return; }
    for (let k = 0; k < list.length; k++) list[k].enabled = k === track;
    soloed.current.add(el);
    applyVolumes();
    const v = video.current;
    if (v) {
      el.playbackRate = v.playbackRate;
      el.currentTime = v.currentTime;
      if (!v.paused) void el.play().catch(() => {});
    }
  }

  // Follow the video: play, pause, seek, speed; nudge back any drift.
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    const all = () => pool.current?.all() ?? [];
    const align = (force: boolean) => {
      for (const el of all()) {
        // A seek still under way would read as drift and seek again forever.
        if (el.seeking) continue;
        if (force || Math.abs(el.currentTime - v.currentTime) > 0.2) el.currentTime = v.currentTime;
      }
    };
    const play = () => { boost.current.resume(); align(true); for (const el of all()) if (el.paused) void el.play().catch(() => {}); };
    const pause = () => { for (const el of all()) el.pause(); };
    // Seek once the video has landed, not on every step of a drag.
    const seeked = () => align(true);
    const waiting = () => { for (const el of all()) el.pause(); };
    const playing = () => play();
    const rate = () => { for (const el of all()) el.playbackRate = v.playbackRate; };
    v.addEventListener("play", play);
    v.addEventListener("playing", playing);
    v.addEventListener("pause", pause);
    v.addEventListener("waiting", waiting);
    v.addEventListener("seeked", seeked);
    v.addEventListener("ratechange", rate);
    const drift = setInterval(() => { if (!v.paused && !v.seeking) align(false); }, 1000);
    if (!v.paused) play();
    return () => {
      v.removeEventListener("play", play);
      v.removeEventListener("playing", playing);
      v.removeEventListener("pause", pause);
      v.removeEventListener("waiting", waiting);
      v.removeEventListener("seeked", seeked);
      v.removeEventListener("ratechange", rate);
      clearInterval(drift);
      for (const el of all()) el.pause();
    };
  }, [video, path]);

  return null;
}
