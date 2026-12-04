import type { ClipInfo } from "./types.ts";
import { isSessionRecording } from "./studio-data.ts";
export function clipTime(s: number) {
  const tenths = Math.max(0, Math.round(s * 10));
  const m = Math.floor(tenths / 600);
  const sec = (tenths % 600) / 10;
  return `${m}:${sec.toFixed(1).padStart(4, "0")}`;
}

// Thumbnails live at a deterministic path next to the clip, so a card can
// show one before the backend confirms it exists (broken loads fall back
// to the placeholder underneath).
export function guessThumb(clipPath: string) {
  const slash = clipPath.lastIndexOf("/");
  const name = clipPath.slice(slash + 1);
  return `${clipPath.slice(0, slash)}/.thumbs/${name}.jpg`;
}

// Video bitrate a size-budgeted export gets for a given duration.
export function discordKbps(seconds: number, budgetMb = 10) {
  return Math.max(200, (budgetMb * 8192 * 0.94) / seconds - 96);
}

export function formatSize(bytes: number) {
  const gb = 1024 ** 3;
  if (bytes >= gb) return `${(bytes / gb).toFixed(1)} GB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

export function formatDuration(s: number) {
  if (!s || !isFinite(s)) return "";
  const m = Math.floor(s / 60);
  const sec = Math.floor(s % 60);
  return `${m}:${sec.toString().padStart(2, "0")}`;
}

export function relativeTime(ms: number) {
  const diff = Date.now() - ms;
  const mins = Math.floor(diff / 60000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d ago`;
  return new Date(ms).toLocaleDateString();
}

const GAME_COLORS: Record<string, string> = {
  valorant: "#c4a0ec",
  cs2: "#f5a623",
  apex: "#ff8c42",
  r5apex: "#ff8c42",
  rocketleague: "#3a7dff",
  overwatch: "#f77f00",
  rainbowsix: "#f0d43a",
  r6: "#f0d43a",
  marathon: "#42d7c8",
  arenabreakout: "#8ce99a",
  fortnite: "#a78bfa",
  hunt: "#c92a2a",
  lol: "#3bc9db",
  deeprock: "#fab005",
  edits: "#8a8f9a",
};

// Output of a ClipForge edit (trim/export/gif/frame/montage) rather than a
// recording — grouped under "Edits" so game groups stay clean.
export function isEdit(name: string) {
  return /_discord\.|_trim_|_gif\.gif$|_frame_|^Montage_/.test(name);
}

// "<Game> Session <date time>.mp4" from full-session recording.
export const isSession = isSessionRecording;

export function gameOf(clip: ClipInfo) {
  if (isEdit(clip.name)) return "Edits";
  // "<Game> <timestamp>.mp4" — anything without that shape (UUIDs,
  // one-word names) groups under "Other".
  const first = clip.name.split(" ")[0];
  if (first === clip.name || first.length > 24) return "Other";
  return first;
}

export function gameColor(game: string) {
  const key = game.toLowerCase();
  for (const [k, v] of Object.entries(GAME_COLORS)) {
    if (key.includes(k)) return v;
  }
  return "#7fe6d7";
}
