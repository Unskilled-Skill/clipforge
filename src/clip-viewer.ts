// Pure maths for the enlarged clip viewer (ClipLightbox): zoom toward the
// cursor, pan clamping, speed ladder, frame stepping and the mpv-style keymap.

export type View = { zoom: number; x: number; y: number };
export type Box = { w: number; h: number };

export const MAX_ZOOM = 8;
export const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];

/** Keep the zoomed video covering the box: no gaps past its edges. */
export function clampView(v: View, box: Box): View {
  const zoom = Math.min(MAX_ZOOM, Math.max(1, v.zoom));
  const clamp = (t: number, size: number) => Math.min(0, Math.max(size - size * zoom, t));
  return { zoom, x: clamp(v.x, box.w), y: clamp(v.y, box.h) };
}

/** Scale by `factor` keeping the content point under (cx, cy) where it is. */
export function zoomAt(v: View, factor: number, cx: number, cy: number, box: Box): View {
  const zoom = Math.min(MAX_ZOOM, Math.max(1, v.zoom * factor));
  if (zoom === 1) return { zoom: 1, x: 0, y: 0 };
  const qx = (cx - v.x) / v.zoom;
  const qy = (cy - v.y) / v.zoom;
  return clampView({ zoom, x: cx - qx * zoom, y: cy - qy * zoom }, box);
}

/** Next rung of the speed ladder up (dir 1) or down (dir -1). */
export function nextSpeed(speed: number, dir: 1 | -1): number {
  if (dir > 0) return SPEEDS.find((s) => s > speed + 1e-9) ?? SPEEDS[SPEEDS.length - 1];
  return [...SPEEDS].reverse().find((s) => s < speed - 1e-9) ?? SPEEDS[0];
}

/** One frame forward or back, kept inside [0, duration]. */
export function frameStep(time: number, dir: 1 | -1, duration: number, fps = 60): number {
  const end = Number.isFinite(duration) && duration > 0 ? duration : time;
  return Math.min(end, Math.max(0, time + dir / fps));
}

export type ViewerAction =
  | "play" | "fullscreen" | "frame+" | "frame-" | "speed+" | "speed-" | "speed1"
  | "seek+" | "seek-" | "seekBig+" | "seekBig-" | "zoom+" | "zoom-" | "reset" | "mute";

/** mpv-flavoured bindings. Shift+arrows seek further. */
export function viewerKey(key: string, shift = false): ViewerAction | null {
  switch (key) {
    case " ": case "k": case "p": return "play";
    case "f": case "F": return "fullscreen";
    case ".": return "frame+";
    case ",": return "frame-";
    case "]": return "speed+";
    case "[": return "speed-";
    case "Backspace": return "speed1";
    case "ArrowRight": return shift ? "seekBig+" : "seek+";
    case "ArrowLeft": return shift ? "seekBig-" : "seek-";
    case "+": case "=": return "zoom+";
    case "-": return "zoom-";
    case "0": return "reset";
    case "m": return "mute";
    default: return null;
  }
}
