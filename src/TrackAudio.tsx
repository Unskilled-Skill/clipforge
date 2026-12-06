// Plays chosen audio tracks of a recording alongside its video: one hidden
// <audio> per heard track, each soloed to its stream (WebView2 plays only one
// of a video's own tracks at a time), kept in step with the video. While this
// is mounted the video itself is muted, so nothing plays twice; muting holds
// across source changes, where the video's own track list reloads with its
// default track enabled again.
//
// Only heard tracks get an element: every element streams the whole file, so
// idle ones would only compete with the video for reads and seeks. Callers
// mount this only when the plain video can't play the mix (the audio-track
// API exists and the mix isn't just the default track at full volume).

import { useEffect, useRef, type RefObject } from "react";
import { convertFileSrc } from "./tauri-shim";
import { playerLog } from "./player-diag";

type TrackList = { length: number; [i: number]: { enabled: boolean } };
export const tracksOf = (el: HTMLMediaElement | null) => (el as unknown as { audioTracks?: TrackList } | null)?.audioTracks;

export function TrackAudio({ video, path, keep, gain }: {
  video: RefObject<HTMLVideoElement | null>;
  path: string;
  keep: Set<number>;
  /** Volume per track, 0-1 (missing: full). */
  gain?: Record<number, number>;
}) {
  const els = useRef<Record<number, HTMLAudioElement | null>>({});
  // Elements soloed to their track; until then they stay silent.
  const soloed = useRef(new WeakSet<HTMLAudioElement>());
  const heard = [...keep].sort((a, b) => a - b);

  function applyVolumes() {
    for (const [key, el] of Object.entries(els.current)) {
      if (el) el.volume = soloed.current.has(el) ? Math.max(0, Math.min(1, gain?.[Number(key)] ?? 1)) : 0;
    }
  }
  useEffect(applyVolumes);

  // The video stays silent while this plays its tracks.
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    v.muted = true;
    return () => { v.muted = false; };
  }, [video, path]);

  function solo(el: HTMLAudioElement, track: number) {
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
    const all = () => Object.values(els.current).filter((el): el is HTMLAudioElement => !!el);
    const align = (force: boolean) => {
      for (const el of all()) if (force || Math.abs(el.currentTime - v.currentTime) > 0.2) el.currentTime = v.currentTime;
    };
    const play = () => { align(true); for (const el of all()) void el.play().catch(() => {}); };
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

  return (
    <>
      {heard.map((i) => (
        <audio
          key={`${path}#${i}`}
          ref={(el) => { els.current[i] = el; }}
          src={convertFileSrc(path)}
          preload="auto"
          onLoadedMetadata={(e) => solo(e.currentTarget, i)}
          onError={(e) => playerLog("audio", `track ${i} error ${e.currentTarget.error?.code}: ${e.currentTarget.error?.message ?? ""}`)}
        />
      ))}
    </>
  );
}
