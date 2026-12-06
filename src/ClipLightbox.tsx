import { useEffect, useRef, useState } from "react";
import { ArrowsIn, ArrowsOut, MagnifyingGlassMinus, Pause, Play, SpeakerHigh, SpeakerSlash, X } from "@phosphor-icons/react";
import { Modal } from "./panels";
import { convertFileSrc } from "./tauri-shim";
import { clampView, frameStep, nextSpeed, viewerKey, zoomAt, type View } from "./clip-viewer";
import "./clip-lightbox.css";

const HOME: View = { zoom: 1, x: 0, y: 0 };

function clock(s: number) {
  if (!Number.isFinite(s)) return "0:00";
  const m = Math.floor(s / 60);
  const sec = Math.floor(s % 60);
  return `${m}:${String(sec).padStart(2, "0")}`;
}

/// Large view of one clip, mpv-style: wheel zooms toward the cursor, drag pans,
/// , . step frames, [ ] change speed, f or double-click goes fullscreen.
/// Esc or a click on the backdrop closes it (Esc leaves fullscreen first).
export function ClipLightbox(props: { path: string; title: string; poster?: string; startAt?: number; onClose: () => void }) {
  const { path, title, poster, startAt, onClose } = props;
  const box = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const video = useRef<HTMLVideoElement>(null);
  const [view, setView] = useState<View>(HOME);
  const viewRef = useRef(view);
  viewRef.current = view;
  const [playing, setPlaying] = useState(false);
  const [now, setNow] = useState(0);
  const [duration, setDuration] = useState(0);
  const [speed, setSpeed] = useState(1);
  const [muted, setMuted] = useState(false);
  const [full, setFull] = useState(false);
  const [osd, setOsd] = useState<string | null>(null);
  // Hidden until the first real frame (at startAt) is decoded: the small
  // library thumbnail stretched to full size looked worse than a soft backdrop.
  const [ready, setReady] = useState(false);
  useEffect(() => setReady(false), [path]);
  const osdTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const drag = useRef<{ x: number; y: number; vx: number; vy: number; moved: boolean } | null>(null);

  const flash = (text: string) => {
    setOsd(text);
    clearTimeout(osdTimer.current);
    osdTimer.current = setTimeout(() => setOsd(null), 900);
  };
  const size = () => {
    const r = stage.current?.getBoundingClientRect();
    return { w: r?.width ?? 1, h: r?.height ?? 1 };
  };
  const zoomBy = (factor: number, cx?: number, cy?: number) => {
    const b = size();
    const next = zoomAt(viewRef.current, factor, cx ?? b.w / 2, cy ?? b.h / 2, b);
    setView(next);
    flash(`Zoom ${Math.round(next.zoom * 100)}%`);
  };
  const togglePlay = () => {
    const v = video.current;
    if (!v) return;
    if (v.paused) void v.play().catch(() => {});
    else v.pause();
  };
  const toggleFull = () => {
    if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
    else void box.current?.requestFullscreen().catch(() => {});
  };
  const applySpeed = (s: number) => {
    if (video.current) video.current.playbackRate = s;
    setSpeed(s);
    flash(`Speed ${s}×`);
  };
  const seekBy = (delta: number) => {
    const v = video.current;
    if (!v) return;
    v.currentTime = Math.min(v.duration || 0, Math.max(0, v.currentTime + delta));
  };

  const run = (action: NonNullable<ReturnType<typeof viewerKey>>) => {
    const v = video.current;
    if (!v) return;
    switch (action) {
      case "play": togglePlay(); break;
      case "fullscreen": toggleFull(); break;
      case "frame+": case "frame-":
        v.pause();
        v.currentTime = frameStep(v.currentTime, action === "frame+" ? 1 : -1, v.duration);
        flash(action === "frame+" ? "Frame ›" : "‹ Frame");
        break;
      case "speed+": applySpeed(nextSpeed(v.playbackRate, 1)); break;
      case "speed-": applySpeed(nextSpeed(v.playbackRate, -1)); break;
      case "speed1": applySpeed(1); break;
      case "seek+": seekBy(5); break;
      case "seek-": seekBy(-5); break;
      case "seekBig+": seekBy(30); break;
      case "seekBig-": seekBy(-30); break;
      case "zoom+": zoomBy(1.25); break;
      case "zoom-": zoomBy(0.8); break;
      case "reset": setView(HOME); flash("Zoom 100%"); break;
      case "mute": v.muted = !v.muted; break;
    }
  };
  const runRef = useRef(run);
  runRef.current = run;

  // Capture phase so the library shortcuts underneath never see these keys.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const action = viewerKey(e.key, e.shiftKey);
      if (!action) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      runRef.current(action);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  // Wheel zoom needs a non-passive listener to stop the page scrolling.
  useEffect(() => {
    const el = stage.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const b = { w: r.width, h: r.height };
      const next = zoomAt(viewRef.current, e.deltaY < 0 ? 1.2 : 1 / 1.2, e.clientX - r.left, e.clientY - r.top, b);
      setView(next);
      flash(`Zoom ${Math.round(next.zoom * 100)}%`);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  useEffect(() => {
    const onFull = () => {
      setFull(document.fullscreenElement === box.current);
      setView(HOME);
    };
    document.addEventListener("fullscreenchange", onFull);
    return () => {
      document.removeEventListener("fullscreenchange", onFull);
      clearTimeout(osdTimer.current);
      if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
    };
  }, []);

  const close = () => {
    if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
    else onClose();
  };

  return (
    <Modal label={`Enlarged view of ${title}`} className="clip-lightbox" onClose={close}>
      <div ref={box} className={`clb-box ${full ? "full" : ""}`}>
        <div
          ref={stage}
          className={`clb-stage ${view.zoom > 1 ? "zoomed" : ""} ${drag.current?.moved ? "dragging" : ""}`}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            drag.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y, moved: false };
            if (view.zoom > 1) e.currentTarget.setPointerCapture(e.pointerId);
          }}
          onPointerMove={(e) => {
            const d = drag.current;
            if (!d || viewRef.current.zoom <= 1) return;
            const dx = e.clientX - d.x;
            const dy = e.clientY - d.y;
            if (!d.moved && Math.hypot(dx, dy) < 4) return;
            d.moved = true;
            setView(clampView({ zoom: viewRef.current.zoom, x: d.vx + dx, y: d.vy + dy }, size()));
          }}
          onPointerUp={() => {
            const d = drag.current;
            drag.current = null;
            if (d && !d.moved) togglePlay();
          }}
          onDoubleClick={toggleFull}
        >
          {poster && !ready && <img className="clb-poster" src={poster} alt="" aria-hidden="true" />}
          <video
            ref={video}
            src={convertFileSrc(path)}
            autoPlay
            className={ready ? "ready" : undefined}
            playsInline
            aria-label={`Playing ${title}`}
            style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.zoom})` }}
            onLoadedMetadata={(e) => {
              setDuration(e.currentTarget.duration);
              if (startAt) e.currentTarget.currentTime = startAt;
            }}
            onLoadedData={() => { if (!startAt) setReady(true); }}
            onPlaying={() => setReady(true)}
            onCanPlay={() => { if (!startAt) setReady(true); }}
            onTimeUpdate={(e) => setNow(e.currentTarget.currentTime)}
            onSeeked={(e) => { setNow(e.currentTarget.currentTime); setReady(true); }}
            onPlay={() => setPlaying(true)}
            onPause={() => setPlaying(false)}
            onVolumeChange={(e) => setMuted(e.currentTarget.muted)}
          />
          {osd && <div className="clb-osd mono" aria-live="polite">{osd}</div>}
        </div>

        <div className="clb-bar">
          <button type="button" className="clb-btn" aria-label={playing ? "Pause" : "Play"} title="Play / pause (Space)" onClick={togglePlay}>
            {playing ? <Pause size={15} weight="fill" /> : <Play size={15} weight="fill" />}
          </button>
          <span className="clb-time mono">{clock(now)}</span>
          <input
            type="range"
            className="clb-seek"
            min={0}
            max={duration || 0}
            step="any"
            value={now}
            aria-label="Seek"
            onChange={(e) => {
              const t = Number(e.currentTarget.value);
              if (video.current) video.current.currentTime = t;
              setNow(t);
            }}
          />
          <span className="clb-time mono">{clock(duration)}</span>
          <button type="button" className="clb-chip mono" title="Speed: [ slower, ] faster, Backspace resets" onClick={() => applySpeed(speed === 1 ? 0.25 : 1)}>
            {speed}×
          </button>
          {view.zoom > 1 && (
            <button type="button" className="clb-chip mono" title="Reset zoom (0)" onClick={() => setView(HOME)}>
              <MagnifyingGlassMinus size={13} /> {Math.round(view.zoom * 100)}%
            </button>
          )}
          <button type="button" className="clb-btn" aria-label={muted ? "Unmute" : "Mute"} title="Mute (m)" onClick={() => run("mute")}>
            {muted ? <SpeakerSlash size={15} /> : <SpeakerHigh size={15} />}
          </button>
          <button type="button" className="clb-btn" aria-label={full ? "Exit fullscreen" : "Fullscreen"} title="Fullscreen (f, double-click)" onClick={toggleFull}>
            {full ? <ArrowsIn size={15} /> : <ArrowsOut size={15} />}
          </button>
          <button type="button" className="clb-btn" aria-label="Close" title="Close (Esc)" onClick={close}>
            <X size={15} />
          </button>
        </div>
        <p className="clb-hint">
          <span className="clb-title">{title}</span>
          <span>Scroll to zoom · drag to pan · , . frame step · [ ] speed · f fullscreen · Esc close</span>
        </p>
      </div>
    </Modal>
  );
}
