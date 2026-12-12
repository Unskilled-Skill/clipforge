// Thin indirection over the Tauri APIs so the UI can also run in a plain
// browser (vite dev without Tauri) with mock data for design work.
import { convertFileSrc as realConvert, invoke as realInvoke } from "@tauri-apps/api/core";
import { listen as realListen } from "@tauri-apps/api/event";
import { getVersion as realGetVersion } from "@tauri-apps/api/app";
import {
  confirm as realConfirmDialog,
  open as realOpenDialog,
  type OpenDialogOptions,
} from "@tauri-apps/plugin-dialog";
import { openUrl as realOpenUrl } from "@tauri-apps/plugin-opener";
import type { MatchInfo, RecordingMetadata } from "./types";

const inTauri = "__TAURI_INTERNALS__" in window;

const mockSettings = {
  clips_dir: "D:/RECORDINGS/Clips",
  game_exes: ["cs2.exe", "valorant-win64-shipping.exe", "rainbowsix.exe"],
  game_blacklist: [],
  window_capture_games: [],
  mic_noise_suppression: true,
  mic_gate: "medium",
  run_elevated: false,
  admin_rule: "ask",
  admin_rule_games: { "valorant-win64-shipping.exe": "auto" },
  discord_target_mb: 10,
  vc_exe: "discord.exe",
  vc_exes: [],
  other_apps: [],
  audio_mix: "everything",
  mic_device: "default",
  output_device: "default",
  export_tracks: [0],
  record_tracks: [0, 1, 2, 3, 4],
  launch_at_login: true,
  auto_manage_buffer: true,
  hotkey_save: "alt+f10",
  hotkey_short: "shift+alt+f10",
  short_clip_seconds: 30,
  max_storage_gb: 100,
  backup_dir: "F:/My Drive/Media/Clips",
  catbox_userhash: "",
  r2_account_id: "",
  r2_access_key_id: "",
  r2_secret: "",
  r2_bucket: "",
  r2_public_url: "",
  litterbox_expiry: "72h",
  auto_clip: false,
  auto_clip_delay_s: 8,
  auto_clip_min_kills: 1,
  auto_clip_games: {},
  session_recording: true,
  session_highlights: true,
  valorant_match_check: true,
  replay_seconds: 180,
  video_fps: 60,
  video_height: 0,
  bitrate_mbps: 0,
  encoder_pref: "auto",
};

const mockDefaults = structuredClone(mockSettings);
let mockFavorites: string[] = [];
const mockDeleted = new Map<string, (typeof mockClips)[number]>();

const games = ["Valorant", "Rainbowsix", "Marathon", "Cs2", "Apex"];
// Browser-only fixtures for checking the first-run and capture-problem boards,
// and ?preview=big: a 600-clip library for checking render speed.
const mockPreview = new URLSearchParams(location.search).get("preview");
const mockSession=(i:number)=>i===12||i===13||(i>=50&&i%50===49);
const mockClips = Array.from({ length: mockPreview === "empty" ? 0 : mockPreview === "huge" ? 10000 : mockPreview === "big" ? 600 : 14 }, (_, i) => ({
  path: `D:/RECORDINGS/Clips/mock-${i}.mp4`,
  name: `${i === 12 ? "Valorant" : games[i % games.length]} ${mockSession(i) ? "Session " : ""}2026-07-0${(i % 7) + 1} 2${i % 10}-1${i % 6}-0${i % 9}.mp4`,
  modified_ms: Date.now() - i * 3600_000 * 5,
  size_bytes: 120_000_000 + (i%20) * 37_000_000,
}));
// A burst from one sitting (minutes apart), so the library shows a game run.
if (mockPreview !== "empty") {
  for (let j = 0; j < 5; j++) {
    mockClips.push({
      path: `D:/RECORDINGS/Clips/mock-run-${j}.mp4`,
      name: `Bf6 2026-10-27 20-${37 + j * 5}-0${j}.mp4`,
      modified_ms: Date.now() - (75 + j * 5) * 60_000,
      size_bytes: 84_000_000 + j * 6_000_000,
    });
  }
  // A Discord export of one of them, made later: it files under the match.
  mockClips.push({ path: "D:/RECORDINGS/Clips/Bf6 2026-10-27 20-42-01_discord.mp4", name: "Bf6 2026-10-27 20-42-01_discord.mp4", modified_ms: Date.now() - 5 * 60_000, size_bytes: 9_800_000 });
  // ...and the whole match recorded alongside (Whole match mode).
  mockClips.push({
    path: "D:/RECORDINGS/Clips/mock-run-session.mp4",
    name: "Bf6 Session 2026-10-27 20-34-00.mp4",
    modified_ms: Date.now() - 74 * 60_000,
    size_bytes: 2_100_000_000,
  });
  // Two League ARAM games back to back, each recorded whole with two clips.
  for (let m = 0; m < 2; m++) {
    const end = Date.now() - (150 + m * 30) * 60_000;
    mockClips.push({ path: `D:/RECORDINGS/Clips/mock-lol-${m}-session.mp4`, name: `lol Session 2026-10-27 1${8 - m}-10-00.mp4`, modified_ms: end, size_bytes: 1_400_000_000 });
    for (let j = 0; j < 2; j++) mockClips.push({ path: `D:/RECORDINGS/Clips/mock-lol-${m}-${j}.mp4`, name: `lol 2026-10-27 1${8 - m}-${15 + j * 6}-00.mp4`, modified_ms: end - (12 - j * 6) * 60_000, size_bytes: 70_000_000 });
  }
}

const mockThumbs = Object.fromEntries(
  mockClips.map((c, i) => [c.path, { thumb: `mock://thumb-${i}`, duration: 34 + (i%16) * 11 }])
);
if (mockThumbs["D:/RECORDINGS/Clips/mock-run-session.mp4"]) mockThumbs["D:/RECORDINGS/Clips/mock-run-session.mp4"].duration = 25 * 60;
for (const m of [0, 1]) if (mockThumbs[`D:/RECORDINGS/Clips/mock-lol-${m}-session.mp4`]) mockThumbs[`D:/RECORDINGS/Clips/mock-lol-${m}-session.mp4`].duration = 18 * 60;

// Sample context for visual verification only; native builds read persisted sources.
function mockRecordingMetadata(input: string): RecordingMetadata | null {
  // The sample run: one match, each clip in its own round.
  if (input.includes("mock-run-session")) {
    const info: MatchInfo = { id: "demo-run", game: "bf6.exe", source: "demo", map: "Siege of Cairo", mode: "Conquest", score: { won: 3, lost: 2 }, result: "won", round_results: {} };
    return { version: 1, is_session: true, matches: [{ start: 0, end: 1500, info }], rounds: [] };
  }
  const lol = input.match(/mock-lol-(\d)-(\w+)/);
  if (lol) {
    const m = Number(lol[1]);
    const clip = mockClips.find((c) => c.path === input);
    const info: MatchInfo = { id: `demo-lol-${m}`, game: "League of Legends.exe", source: "league-live", map: "Howling Abyss", mode: "Kiwi", score: null, result: m ? "won" : "lost", round_results: {},
      clock_start: clip && lol[2] === "session" ? Math.round((clip.modified_ms - 18 * 60_000) / 1000) : null,
      player_stats: m ? { champion: "Kai'Sa", kills: 14, deaths: 6, assists: 21, cs: 48, gold: 17_210, champion_damage: 41_877, vision_score: 0, finalized: true, deaths_at: [95, 301, 488, 640, 851, 1002], assists_at: [140, 222, 415, 660, 905, 1012] }
        : { champion: "Lissandra", kills: 6, deaths: 14, assists: 18, cs: 39, gold: 15_966, champion_damage: 30_186, vision_score: 0, finalized: true, deaths_at: [212, 420, 506, 615, 790, 830, 1001], assists_at: [180, 260, 418, 650, 700, 912, 1050] } };
    return { version: 1, is_session: lol[2] === "session", matches: [{ start: 0, end: 30, info }], rounds: [] };
  }
  const run = input.match(/mock-run-(\d+)/);
  if (run) {
    const j = Number(run[1]);
    const info: MatchInfo = { id: "demo-run", game: "bf6.exe", source: "demo", map: "Siege of Cairo", mode: "Conquest", score: { won: 3, lost: 2 }, result: "won", round_results: { "3": "won", "4": "lost", "5": "won", "6": "won", "7": "lost" } };
    const number = 7 - j;
    return { version: 1, is_session: false, matches: [{ start: 0, end: 30, info }], rounds: [{ match_id: info.id, number, start: 0, end: 30, result: info.round_results[String(number)] as "won" | "lost" }] };
  }
  const i=Number(input.match(/mock-(\d+)/)?.[1]??-1);
  // Match data comes from CS2's Game State Integration: the CS2 clips
  // (every fifth from 3) and the CS2 full session (13).
  if (![3,8,13].includes(i)) return null;
  const info: MatchInfo={id:"demo-cs2",game:"cs2.exe",source:"cs2-gsi",map:"de_nuke",mode:"Competitive",score:{won:13,lost:9},result:"won",round_results:{"4":"won","9":"won","13":"lost","17":"won"}};
  const bounds=[0,9,20,30,39.066667];
  const rounds=i>=12 ? [4,9,13,17].map((number,j)=>({match_id:info.id,number,start:bounds[j],end:bounds[j+1],result:info.round_results[String(number)]})) : [{match_id:info.id,number:9,start:0,end:mockThumbs[input]?.duration??34,result:info.round_results["9"]}];
  return {version:1,is_session:i>=12,matches:[{start:0,end:i>=12?39.066667:mockThumbs[input]?.duration??34,info}],rounds};
}

async function mockInvoke(cmd: string, _args?: Record<string, unknown>): Promise<unknown> {
  switch (cmd) {
    case 'render_export_job': return 'D:/RECORDINGS/Clips/preview-export.mp4';
    case 'cancel_export_job': return null;
    case 'capture_history': return [];
    case 'record_capture_check': return null;
    case "list_recording_metadata":
      return Object.fromEntries(((_args?.inputs??[]) as string[]).map(input=>[input,mockRecordingMetadata(input)]).filter(([,data])=>data));
    case "load_recording_metadata":
      return mockRecordingMetadata(String(_args?.input??""));
    case "supervisor_state":
      return mockPreview === "admin" ? {
        obs_running: true, connected: true, game: "valorant-win64-shipping.exe",
        buffer_active: false, paused: false, obs_needs_restart: false, obs_outdated: null,
        engine_downloading: false, engine_error: null, render_lag: false, encoder_lag: false,
        game_elevated: true,
      } : null;
    case "recycle_clip": {
      const path = String(_args?.path);
      const index = mockClips.findIndex((clip) => clip.path === path);
      if (index < 0) throw new Error("Clip not found");
      mockDeleted.set(path, mockClips.splice(index, 1)[0]);
      return path;
    }
    case "restore_clip": {
      const id = String(_args?.id);
      const clip = mockDeleted.get(id);
      if (!clip) throw new Error("Clip is no longer in the Recycle Bin");
      mockClips.push(clip);
      mockDeleted.delete(id);
      return null;
    }
    case "save_settings":
      Object.assign(mockSettings, structuredClone(_args?.settings));
      mockSettings.game_exes = mockSettings.game_exes.map(exe => exe.trim().toLowerCase()).filter(exe => exe && !mockSettings.game_blacklist.some((blocked: string) => blocked === exe) && !/^discord(ptb|canary)?\.exe$/.test(exe));
      return null;
    case "list_audio_devices":
      return { inputs: [{ id: "{mic-1}", name: "Mic In (Elgato Wave:3)" }, { id: "{mic-2}", name: "Headset Microphone (Arctis Nova 7X)" }], outputs: [{ id: "{out-1}", name: "Headphones (Arctis Nova 7X)" }, { id: "{out-2}", name: "Speakers (Realtek Audio)" }] };
    case "list_game_icons":
      return {};
    case "load_settings":
      return structuredClone(mockSettings);
    case "list_clips":
      return [...mockClips];
    case "gen_thumbnails":
      return mockThumbs;
    case "processing_jobs": {
      // ?preview=processing: a full match still remuxing plus a highlight being cut.
      if (new URLSearchParams(location.search).get("preview") !== "processing") return [];
      const session = mockClips.find(c => / Session /.test(c.name));
      const clip = mockClips.find(c => !/ Session /.test(c.name));
      return [
        session && { id: 1, path: session.path, label: "Finishing full match" },
        clip && { id: 2, path: clip.path, label: "Cutting highlight" },
      ].filter(Boolean);
    }
    case "analyze_black":
      return { is_black: Math.random() < 0.3 };
    case "obs_connect":
      return { connected: true, replay_buffer_active: false, obs_version: "31.0.3" };
    case "load_favorites":
      return mockFavorites;
    case "toggle_favorite": {
      const p = (_args as { path: string }).path;
      mockFavorites = mockFavorites.includes(p)
        ? mockFavorites.filter((x) => x !== p)
        : [...mockFavorites, p];
      return mockFavorites;
    }
    case "list_audio_tracks":
      return 5;
    case "clip_fps":
      return 60;
    case "audio_track_roles":
      return ["mix", "game", "voice", "desktop", "mic"];
    case "load_markers":
      // Two clips of the sample Bf6 run have kills, for the match view.
      if (/mock-run-[13]\./.test((_args as { input: string }).input)) return [6.5, 21.2];
      if ((_args as { input: string }).input.includes("mock-run-session")) return [320, 335, 700, 1012, 1027];
      if ((_args as { input: string }).input.includes("mock-lol-")) return (_args as { input: string }).input.includes("session") ? [140, 412, 418, 655, 902, 1010] : [8.5, 14.2];
      // Every third mock clip has kill markers, for editor design work.
      return (_args as { input: string }).input.match(/mock-(\d+)/)?.[1] &&
        Number((_args as { input: string }).input.match(/mock-(\d+)/)![1]) % 3 === 0
        ? [4.2, 11.9, 12.6, 13.4, 23.5] // a quick triple shows marker grouping
        : [];
    case "copy_clip":
      return null;
    case "gen_filmstrip":
      return "mock://filmstrip.reel20.jpg";
    case "take_update_notes":
      // Show the what's-new modal once per browser tab, like a real update.
      if (!sessionStorage.getItem("mock_whatsnew")) {
        sessionStorage.setItem("mock_whatsnew", "1");
        return {
          version: "0.1.99",
          notes: "Mock release notes: kill markers on the timeline, trim-aware montage, hover previews.",
        };
      }
      return null;
    case "disk_free":
      return 3_400_000_000; // low on purpose — shows the warning banner in dev
    case "gen_waveform":
      return "mock://waveform";
    case "gen_waveforms":
      return [0, 1, 2, 3, 4].map((track) => ({ track, waveform: `mock://wave-${track}` }));
    case "export_montage":
    case "export_gif":
    case "export_frame":
      return "D:/RECORDINGS/Clips/mock-out.mp4";
    case "rename_clip":
      return `D:/RECORDINGS/Clips/${(_args as { newName: string }).newName}.mp4`;
    case "setup_status":
      return { obs_installed: true, ffmpeg_installed: true };
    case "obs_diagnostics":
      return {
        obs_connected: true,
        obs_version: "32.2.2",
        obs_outdated: false,
        output_mode: "Advanced",
        encoder: "av1_texture_amf",
        best_encoder: "av1_texture_amf",
        rate_control: "CBR",
        bitrate_kbps: 20000,
        keyint_sec: 1,
        buffer_seconds: 180,
        buffer_ram_mb: 585,
        fps: 60,
        resolution: "1920x1080",
        settings_pending: false,
        health: { render_lag_pct: 0.2, encoder_lag_pct: 0, active_fps: 60, obs_cpu_pct: 1.4 },
        disk_free_bytes: 3.2 * 1024 ** 3,
        ffmpeg_found: true,
        clips_dir_cloud: null,
      };
    case "backup_status":
      return {
        enabled: true,
        folder_ok: true,
        backed_up: 4,
        pending: 1,
        running: false,
        last_run_ms: Date.now() - 12 * 60 * 1000,
        error: null,
      };
    case "backup_now":
      return null;
    case "winget_install":
      return null;
    case "launch_obs":
      return null;
    case "set_run_elevated":
    case "restart_elevated":
    case "ensure_admin_task":
      return null;
    case "open_logs":
      return null;
    case "list_share_links":
      return [{ host: "catbox", url: "https://files.catbox.moe/abc123.mp4", start: 0, end: 30, at: 0 }];
    case "share_catbox":
      return "https://files.catbox.moe/abc123.mp4";
    case "share_litterbox":
      return "https://litter.catbox.moe/abc123.mp4";
    case "share_r2":
      return "https://pub-0123.r2.dev/clipforge/1765500000-clip.mp4";
    case "test_r2":
      return [
        { label: "Account ID", status: "ok", detail: "format looks right", fix: "" },
        { label: "Keys and bucket", status: "ok", detail: "signed in · 0.42 GB of 9.5 GB cap used (4%)", fix: "" },
        { label: "Upload", status: "ok", detail: "test file written", fix: "" },
        { label: "Public link", status: "fail", detail: "public URL answered 404 Not Found", fix: "Bucket → Settings → Public Development URL must be Enabled." },
        { label: "Cleanup", status: "ok", detail: "test file deleted", fix: "" },
      ];
    case "share_health":
      return [
        { label: "H.264 encoder", status: "ok", detail: "h264_amf (GPU)", fix: "" },
        { label: "Cloudflare R2", status: "ok", detail: "signed in · 0.42 GB of 9.5 GB cap used (4%)", fix: "" },
        { label: "catbox.moe", status: "ok", detail: "reachable (a real share is the final proof)", fix: "" },
        { label: "Litterbox", status: "fail", detail: "refusing uploads (412: Invalid uploader)", fix: "Down on their side for everyone. Use R2 instead." },
      ];
    case "share_streamable":
    case "share_youtube":
    case "save_share_link":
    case "copy_link":
      return null;
    case "is_running_elevated":
      return false;
    case "apply_obs_config":
      return null;
    case "list_running_apps":
      return [
        { exe: "minecraft.windows.exe", title: "Minecraft" },
        { exe: "chrome.exe", title: "Google Chrome" },
        { exe: "spotify.exe", title: "Spotify" },
      ];
    case "reset_settings":
      Object.assign(mockSettings, structuredClone(mockDefaults));
      return structuredClone(mockSettings);
    case "remove_watched_game":
      return mockSettings;
    case "list_game_capture_sources":
      return [] as { exe: string; kind: string }[];
    case "add_game_capture_source":
      return null;
    case "test_capture_source":
      return { capturing: true };
    default:
      return null;
  }
}

export const invoke: typeof realInvoke = inTauri
  ? realInvoke
  : (mockInvoke as typeof realInvoke);

// Optional real media for editor design work: drop a clip.mp4 and its
// clip.reel20.jpg into the git-ignored .mock/ folder (vite serves it).
const mockMedia = (p: string) =>
  p.endsWith(".mp4") ? "/.mock/clip.mp4" : p.includes(".reel20.jpg") ? "/.mock/clip.reel20.jpg" : null;

export const convertFileSrc: typeof realConvert = inTauri
  ? realConvert
  : (p: string) =>
      mockMedia(p) ??
      `data:image/svg+xml,${encodeURIComponent(
        `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#1b1f2e"/><rect x="0" y="120" width="320" height="60" fill="#141824"/><circle cx="${(p.length * 37) % 280 + 20}" cy="80" r="26" fill="#2c3350"/></svg>`
      )}`;

// Browser mock: `?mock-setup` fakes a supervisor state with both OBS setup
// banners showing, so they can be designed without a real OBS.
export const listen: typeof realListen = inTauri
  ? realListen
  : (((event: string, handler: (e: { payload: unknown }) => void) => {
      if (event === "supervisor-state" && new URLSearchParams(location.search).has("mock-setup")) {
        setTimeout(() =>
          handler({
            payload: {
              obs_running: true,
              connected: false,
              game: null,
              buffer_active: false,
              paused: false,
              obs_needs_restart: true,
              obs_outdated: "29.1.3",
            },
          }),
        );
      }
      return Promise.resolve(() => {});
    }) as unknown as typeof realListen);

export const openDialog = inTauri
  ? realOpenDialog
  : async (opts?: OpenDialogOptions) =>
      opts?.directory ? "D:/RECORDINGS/Clips" : "C:/Program Files/obs-studio/bin/64bit/obs64.exe";

export const confirmDialog: typeof realConfirmDialog = inTauri
  ? realConfirmDialog
  : (async (message: string) => window.confirm(message)) as typeof realConfirmDialog;

export const getVersion: typeof realGetVersion = inTauri
  ? realGetVersion
  : (async () => "dev") as typeof realGetVersion;

export const openUrl: (url: string) => Promise<void> = inTauri
  ? realOpenUrl
  : async (url: string) => void window.open(url, "_blank", "noopener");

export const isTauri = inTauri;
