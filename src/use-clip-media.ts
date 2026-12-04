import { useEffect, useRef, useState } from "react";
import { invoke } from "./tauri-shim";
import type { TrackRole } from "./audio-tracks";
export function useClipMedia() {
  const generation = useRef(0);
  const [trackRoles, setTrackRoles] = useState<TrackRole[]>(["mix"]);
  const [clipFps, setClipFps] = useState(30);
  const [trackWaves, setTrackWaves] = useState<
    { track: number; waveform: string }[]
  >([]);
  const [filmstrip, setFilmstrip] = useState<string | null>(null);
  const [killMarkers, setKillMarkers] = useState<number[]>([]);
  const cancel = () => {
    generation.current++;
  };
  useEffect(() => cancel, []);
  const load = (
    input: string,
    fps: number,
    onRoles: (r: TrackRole[]) => void,
  ) => {
    const id = ++generation.current;
    const accept =
      <T>(fn: (v: T) => void) =>
      (v: T) => {
        if (id === generation.current) fn(v);
      };
    setTrackRoles(["mix"]);
    setClipFps(fps);
    setTrackWaves([]);
    setFilmstrip(null);
    setKillMarkers([]);
    void invoke<number[]>("load_markers", { input })
      .then(accept((m) => setKillMarkers(m ?? [])))
      .catch(() => {});
    void invoke<number>("clip_fps", { input })
      .then(
        accept((f) => {
          if (f > 0) setClipFps(f);
        }),
      )
      .catch(() => {});
    void invoke<TrackRole[]>("audio_track_roles", { input })
      .then(
        accept((r) => {
          const roles = r.length ? r : ["mix" as TrackRole];
          setTrackRoles(roles);
          onRoles(roles);
        }),
      )
      .catch(() => {});
    void invoke<{ track: number; waveform: string }[]>("gen_waveforms", {
      input,
    })
      .then(accept(setTrackWaves))
      .catch(() => {});
    void invoke<string>("gen_filmstrip", { input })
      .then(accept(setFilmstrip))
      .catch(() => {});
  };
  return {
    trackRoles,
    clipFps,
    trackWaves,
    filmstrip,
    killMarkers,
    load,
    cancel,
  };
}
