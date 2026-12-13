import {curateClip,readDecisions,highlightKey,type Decision} from './highlight-curation';
// Watch a match or browse its highlights. Editing stays in the editor.
// A full recording remains the playback source when available; otherwise
// the player runs through the saved clips in sequence.

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { formatDate } from "./format-date";
import { ArrowLeft, ArrowsIn, ArrowsOut, CornersOut, CaretLeft, CaretRight, Crosshair, FilmStrip, Pause, Play, Scissors, ShareNetwork, SkipBack, SkipForward, SpeakerHigh, SpeakerSlash, Star, User, Layout } from "@phosphor-icons/react";
import { convertFileSrc, invoke, isTauri } from "./tauri-shim";
import { HighlightStrip } from "./HighlightStrip";
import { assistHighlights } from "./session-playback";
import { matchPlayerFacts, withoutResult } from "./match-presentation";
import { ChampionIcon } from "./champion-icon";
import { matchesHighlightSearch } from "./clip-presentation";
import { killEvents, matchMoments, playingHighlightIndex, alignGeneratedHighlights, isPlayerKill, parseHiddenMarks, visibleMoments, type MarkKind, type Moment, type MomentKind } from "./kill-overview";
import { KillOverview, MomentIcon, MOMENT_NAMES } from "./KillOverview";
import { TrackAudio, tracksOf, type TrackPrep } from "./TrackAudio";
import { Booster, MAX_GAIN, trackPlayback } from "./track-playback";
import { playerLog, watchVideo } from "./player-diag";
import "./clip-lightbox.css";
import { mixStreams, setHeard, trackLabels, type RoleMix, type TrackRole } from "./audio-tracks";
import type { ClipInfo, PlayerStats } from "./types";

export type MatchClip = {
  id?: string;
  clip: ClipInfo;
  title: string;
  /** Wall-clock span (ms): the clip was saved at `end`. */
  start: number;
  end: number;
  thumb: string | null;
  /** Rounds this clip covers, as the game reported them (seconds into the clip). */
  rounds?: { number: number; start: number; end: number; result: "won" | "lost" | "draw" | null }[];
  /** A full match recording (the whole game, not a clip of it). */
  full?: boolean;
  /** Virtual highlights seek the full source and edit only this range. */
  range?: [number, number];
  markerTimes?: number[];
  posterAt?: number;
  /** A virtual highlight of our assists (League), shown in its own tab. */
  assist?: boolean;
};

export type MatchRun = {
  key: string;
  label: string;
  meta: string;
  result?: "won" | "lost" | "draw";
  playerStats?: PlayerStats | null;
  /** When the game's own clock read 0:00 (ms), for games with one (League). */
  clockStart?: number;
  /** Deaths, assists and revives of a recording holding several matches,
   * each placed on its own clock (Hunger sessions). */
  moments?: Moment[];
  clips: MatchClip[];
};

const clock = (ms: number) => formatDate(ms, { hour: "numeric", minute: "2-digit" });
const mmss = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
const RESULT = { won: "Won", lost: "Lost", draw: "Draw" } as const;

// Listening mixes: per recording, plus the last one used for new recordings.
const MIX_KEY = "clipforge.matchMix";
type MatchMixes = { last: RoleMix; byPath: Record<string, RoleMix> };
function loadMatchMixes(): MatchMixes {
  try {
    const saved = JSON.parse(localStorage.getItem(MIX_KEY) ?? "null") as MatchMixes | null;
    if (saved?.last && saved.byPath) return saved;
    // Older builds kept only which roles to hear, for every match.
    const heard = JSON.parse(localStorage.getItem("clipforge.matchAudio") ?? "null") as TrackRole[] | null;
    return { last: { heard: heard ?? ["mix"], gain: {} }, byPath: {} };
  } catch { return { last: { heard: ["mix"], gain: {} }, byPath: {} }; }
}

type MatchLayout = { nav: boolean; head: boolean; tabs: boolean; side: boolean; ko: boolean; strip: boolean; sideW?: number; stageH?: number };
const LAYOUT_DEFAULT: MatchLayout = { nav: true, head: true, tabs: true, side: true, ko: true, strip: true };
const LAYOUT_PARTS: [keyof Omit<MatchLayout, "sideW" | "stageH">, string][] = [
  ["nav", "Library sidebar"], ["head", "Match header"], ["tabs", "Match tabs"], ["side", "Side panel"], ["ko", "Kill timeline"], ["strip", "Highlights"],
];

export function MatchView({ runs, initialRun, game, icon, starred, onStar, onEdit, onBack, onMontage, onShare, shareLabel }: {
  onMontage?:(clips:MatchClip[])=>void;
  /** Upload this highlight as an H.264 link (R2) and copy the link. */
  onShare?: (clip: ClipInfo, range?: [number, number]) => void;
  /** Button text: "Share", or upload progress while sharing (then disabled). */
  shareLabel?: string;
  runs: MatchRun[];
  initialRun: number;
  game: string;
  icon?: ReactNode;
  starred: (path: string) => boolean;
  onStar: (clip: ClipInfo) => void;
  onEdit: (clip: ClipInfo, range?: [number, number]) => void;
  onBack: () => void;
}) {
  const [runIndex, setRunIndex] = useState(Math.min(Math.max(0, initialRun), runs.length - 1));
  const run = runs[runIndex];
  const rawClips = run?.clips ?? [];
  const [picked, setPicked] = useState(0);
  const [now, setNow] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [highlightSearch, setHighlightSearch] = useState("");
  const [multikillsOnly, setMultikillsOnly] = useState(false);
  const [markers, setMarkers] = useState<Record<string, number[]>>({});
  const [decisions,setDecisions]=useState<Record<string,Decision>>(()=>{try{return readDecisions(localStorage.getItem('clipforge.highlightDecisions'));}catch{return {};}});
  const [curationError,setCurationError]=useState('');
  const saveDecision=(next:Record<string,Decision>)=>{try{localStorage.setItem('clipforge.highlightDecisions',JSON.stringify(next));setDecisions(next);setCurationError('');setPicked(0);}catch(e){setCurationError('Could not save highlight choices: '+String(e));}};
  const restore=()=>{const next={...decisions};for(const c of hidden)next[highlightKey(c)]={...next[highlightKey(c)],dismissed:false};saveDecision(next);};
  // Deaths, assists and revives come on the game's clock; without one they can't be placed.
  const moments = useMemo(() => run?.moments ?? (run?.clockStart == null ? [] : matchMoments([{ clock_start: run.clockStart / 1000, player_stats: run.playerStats }])), [run]);
  // Assists (League) become their own virtual highlights, kept in a separate tab.
  const allClips=useMemo(()=>[...alignGeneratedHighlights(rawClips,markers),...assistHighlights(rawClips.find(c=>c.full),moments)],[rawClips,markers,moments]);
  const hidden=allClips.filter(c=>!c.full&&decisions[highlightKey(c)]?.dismissed);
  const [highlightTab, setHighlightTab] = useState<"kills" | "assists">("kills");
  const clips = useMemo(() => allClips.filter(c=>c.full||!decisions[highlightKey(c)]?.dismissed).map(c=>curateClip(c,decisions[highlightKey(c)],(()=>{const original=rawClips.find(r=>r.full&&r.clip.path===c.clip.path)??rawClips.find(r=>r.id===c.id&&r.clip.path===c.clip.path)??c;return(original.end-original.start)/1000;})())), [allClips,decisions,rawClips]);
  const video = useRef<HTMLVideoElement>(null);
  const side = useRef<HTMLElement>(null);
  const sideKey = useRef("");
  const pendingSeek = useRef<number | null>(null);
  // Where the latest seek is headed. A drag fires many seeks; the video gets
  // one at a time and the last one wins, and the playhead shows the target
  // (not the old frame's time) until it lands.
  const seekTarget = useRef<number | null>(null);
  function seekVideo(v: HTMLVideoElement, t: number) {
    seekTarget.current = t;
    setNow(t);
    if (!v.seeking) v.currentTime = t;
  }
  const keepPlaying = useRef(false);
  const current = clips[Math.min(picked, clips.length - 1)];
  // A full match recording, when there is one, is what plays.
  const full = clips.find((c) => c.full);
  const source = full ?? current;
  const sourceStart=source?source.start-(source.range?.[0]??0)*1000:0;

  useEffect(()=>{const v=video.current;if(!v||full||!source?.range)return;const [start,end]=source.range;if(v.currentTime<start||v.currentTime>=end){v.currentTime=start;setNow(start);}},[full,source?.clip.path,source?.range?.[0],source?.range?.[1]]);

  // Audio tracks of what's playing (game, voice, mic...): which to hear and
  // how loud. Kept by role per recording; a recording opened for the first
  // time starts from the last mix used, so it carries over between matches.
  const [roles, setRoles] = useState<TrackRole[]>([]);
  const [mixes, setMixes] = useState<MatchMixes>(loadMatchMixes);
  const [mixerReady, setMixerReady] = useState(false);
  const [frameFor, setFrameFor] = useState<string | null>(null);
  // The mixer's per-track files: being made the first time a recording plays them.
  const [trackPrep, setTrackPrep] = useState<TrackPrep | null>(null);
  // A cached file can reach its first frame before the media listeners attach.
  useEffect(() => { const v = video.current; if (source && v && v.readyState >= 2) setFrameFor(source.clip.path); }, [source?.clip.path]);
  useEffect(() => {
    const v = video.current;
    if (!v || !source) return;
    return watchVideo(v, "video");
  }, [source?.clip.path]);
  const [mixerOpen, setMixerOpen] = useState(false);
  // Theater: the player takes the whole window (Esc, a click beside it or the button closes it).
  // Games that tell player kills from mob kills (Hunger) hide mob kills
  // unless asked for; shared by the kill feed and the timeline.
  const [showMobs, setShowMobsNow] = useState(() => localStorage.getItem("ko.showMobs") === "1");
  const setShowMobs = (on: boolean) => { setShowMobsNow(on); localStorage.setItem("ko.showMobs", on ? "1" : "0"); };
  // Deaths, assists and revives the user hid; shared by the kill feed and the timeline.
  const [hiddenMarks, setHiddenMarksNow] = useState(() => parseHiddenMarks(localStorage.getItem("ko.hiddenMarks")));
  const toggleMark = (kind: MarkKind) => setHiddenMarksNow((now) => {
    const next = new Set(now);
    if (!next.delete(kind)) next.add(kind);
    localStorage.setItem("ko.hiddenMarks", [...next].join(","));
    return next;
  });
  const [big, setBigNow] = useState(false);
  // Enlarging glides: the side panels slide away and the player grows into
  // their room, while the transport and match timeline stay under it.
  // Deliberately not skipped for prefers-reduced-motion: Windows reports it
  // whenever "Animation effects" is off, and the user asked for this glide.
  const bigRef = useRef(big); bigRef.current = big;
  const setBig = (next: boolean | ((b: boolean) => boolean)) => {
    const value = typeof next === "function" ? next(bigRef.current) : next;
    if (value === bigRef.current) return;
    const doc = document as Document & { startViewTransition?: (update: () => void) => unknown };
    if (!doc.startViewTransition || document.documentElement.classList.contains("no-motion")) { setBigNow(value); return; }
    doc.startViewTransition(() => flushSync(() => setBigNow(value)));
  };
  const root = useRef<HTMLElement>(null);
  const toggleFullscreen = () => {
    if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
    else { setBig(true); void root.current?.requestFullscreen().catch(() => {}); }
  };
  useEffect(() => () => { if (document.fullscreenElement === root.current) void document.exitFullscreen().catch(() => {}); }, []);
  const mixerRef = useRef<HTMLDivElement>(null);
  // Layout: which sections show and how big the player and side panel are;
  // remembered across matches. Enlarged (theater) ignores it.
  const [layout, setLayoutNow] = useState<MatchLayout>(() => {
    try { return { ...LAYOUT_DEFAULT, ...JSON.parse(localStorage.getItem("mv.layout") ?? "{}") }; } catch { return LAYOUT_DEFAULT; }
  });
  const setLayout = (patch: Partial<MatchLayout>) => setLayoutNow((l) => { const n = { ...l, ...patch }; localStorage.setItem("mv.layout", JSON.stringify(n)); return n; });
  const [layoutOpen, setLayoutOpen] = useState(false);
  // The library sidebar lives outside this view: hide it only while a match is open.
  useEffect(() => {
    document.body.classList.toggle("mv-hide-nav", !layout.nav && !big);
    return () => document.body.classList.remove("mv-hide-nav");
  }, [layout.nav, big]);
  const layoutRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  /** Drag a resize handle: `size` maps the pointer to a patch; double-click resets. */
  const dragResize = (size: (e: PointerEvent, stage: DOMRect) => Partial<MatchLayout>) => (down: React.PointerEvent<HTMLElement>) => {
    const stage = stageRef.current?.getBoundingClientRect();
    if (!stage || down.button !== 0) return;
    down.preventDefault();
    const el = down.currentTarget;
    el.setPointerCapture(down.pointerId);
    el.classList.add("dragging");
    const move = (e: PointerEvent) => setLayout(size(e, stage));
    const up = () => { el.classList.remove("dragging"); el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };
  useEffect(() => {
    setRoles([]); setMixerReady(false);
    if (!source) return;
    let cancelled = false;
    invoke<TrackRole[]>("audio_track_roles", { input: source.clip.path })
      .then((r) => { if (!cancelled) setRoles(r ?? []); })
      .catch(() => {});
    return () => { cancelled = true; };
  }, [source?.clip.path]);
  const roleMix = (source && mixes.byPath[source.clip.path]) || mixes.last;
  const { keep, gain } = mixStreams(roleMix, roles);
  // The mix alone (any volume) is the video's own track: just its volume.
  // Hidden per-track elements only for mixes the video can't play.
  const playback = trackPlayback(keep, gain, mixerReady ? roles.length : 0);
  // Silent while TrackAudio plays the tracks (it mutes the video too).
  const videoVolume = playback.mode === "video" ? playback.volume : 0;
  // Past 100% the video's sound goes through Web Audio (see Booster).
  const videoBoost = useRef(new Booster<HTMLVideoElement>(undefined, (msg) => playerLog("video", msg)));
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    videoBoost.current.set(v, videoVolume);
  }, [videoVolume, source?.clip.path]);
  useEffect(() => {
    const boost = videoBoost.current;
    // A video that left the page is thrown away (each recording gets its own).
    return () => boost.releaseWhere((v) => !v.isConnected);
  }, [source?.clip.path]);
  function changeMix(next: RoleMix) {
    if (!source) return;
    const path = source.clip.path;
    setMixes((prev) => {
      const saved = { last: next, byPath: { ...prev.byPath, [path]: next } };
      try { localStorage.setItem(MIX_KEY, JSON.stringify(saved)); } catch { /* per-session only */ }
      return saved;
    });
  }
  const hearTrack = (i: number, on: boolean) => changeMix(setHeard(roleMix, i, on, roles));
  const setTrackVolume = (i: number, v: number) => {
    const next = { ...roleMix, gain: { ...roleMix.gain, [roles[i]]: v } };
    changeMix(v > 0 && !keep.has(i) ? setHeard(next, i, true, roles) : next);
  };
  useEffect(() => {
    if (!mixerOpen) return;
    const away = (e: PointerEvent) => { if (!mixerRef.current?.contains(e.target as Node)) setMixerOpen(false); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); setMixerOpen(false); } };
    document.addEventListener("pointerdown", away);
    document.addEventListener("keydown", esc, true);
    return () => { document.removeEventListener("pointerdown", away); document.removeEventListener("keydown", esc, true); };
  }, [mixerOpen]);
  useEffect(() => {
    if (!layoutOpen) return;
    const away = (e: PointerEvent) => { if (!layoutRef.current?.contains(e.target as Node)) setLayoutOpen(false); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); setLayoutOpen(false); } };
    document.addEventListener("pointerdown", away);
    document.addEventListener("keydown", esc, true);
    return () => { document.removeEventListener("pointerdown", away); document.removeEventListener("keydown", esc, true); };
  }, [layoutOpen]);

  useEffect(() => {
    setPicked(0);
    setNow(0);
    setHighlightSearch(""); setMultikillsOnly(false);
  }, [runIndex]);

  // Kill markers for every clip in the match (seconds into each clip).
  useEffect(() => {
    let cancelled = false;
    for (const { clip } of clips) {
      if (markers[clip.path]) continue;
      invoke<number[]>("load_markers", { input: clip.path })
        .then((m) => { if (!cancelled) setMarkers((all) => ({ ...all, [clip.path]: m ?? [] })); })
        .catch(() => { if (!cancelled) setMarkers((all) => ({ ...all, [clip.path]: [] })); });
    }
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [run?.key]);

  // The game on real time: from the first clip's start to the last one's end.
  const span = useMemo(() => {
    if (!allClips.length) return { start: 0, end: 1, total: 1 };
    const start = Math.min(...allClips.map((c) => c.start));
    const end = Math.max(...allClips.map((c) => c.end));
    return { start, end, total: Math.max(1000, end - start) };
  }, [allClips]);
  // A full recording already holds every kill; the clips repeat them.
  const kills = killEvents(clips, markers);
  // Rounds on the game's clock: each round's earliest start and latest end
  // across the clips that show it.
  const rounds = useMemo(() => {
    const byNumber = new Map<number, { number: number; start: number; end: number; result: "won" | "lost" | "draw" | null }>();
    // A full recording knows every round; otherwise piece them together
    // from the clips.
    const sources = allClips.some((c) => c.full && c.rounds?.length) ? allClips.filter((c) => c.full) : allClips;
    for (const c of sources) {
      for (const r of c.rounds ?? []) {
        const start = c.start + r.start * 1000;
        const end = c.start + r.end * 1000;
        const seen = byNumber.get(r.number);
        byNumber.set(r.number, seen ? { ...seen, start: Math.min(seen.start, start), end: Math.max(seen.end, end), result: seen.result ?? r.result } : { number: r.number, start, end, result: r.result });
      }
    }
    return [...byNumber.values()].sort((a, b) => a.start - b.start);
  }, [allClips]);
  // Games with their own clock (League) are read on it: "14:32" into the
  // game. Others count minutes from the first clip.
  const zero = run?.clockStart ?? span.start;
  const gameClock = (ms: number) => mmss(Math.max(0, (ms - zero) / 1000));

  function choose(index: number, at = 0, play = false) {
    if (!clips[index]) return;
    keepPlaying.current = play;
    if (full) {
      // One video for the whole game: seek it to that clip's moment.
      const t = Math.max(0, (clips[index].start - full.start) / 1000 + at);
      setPicked(index);
      setNow(t);
      const v = video.current;
      if (v && v.readyState >= 1) {
        seekVideo(v, t);
        if (play) void v.play().catch(() => {});
      } else pendingSeek.current = t;
      return;
    }
    at += clips[index].range?.[0]??0;
    if (index === picked && video.current && video.current.readyState >= 1) {
      seekVideo(video.current, at);
      if (play) void video.current.play().catch(() => {});
      return;
    }
    if(video.current?.readyState&&clips[index].clip.path===source?.clip.path){seekVideo(video.current,at);if(play)void video.current.play().catch(()=>{});}else pendingSeek.current=at;
    setPicked(index);
    setNow(at);
  }

  /** Step to the previous or next clip; over a full recording, to the
   * clip before or after the playhead. */
  function jump(dir: 1 | -1) {
    if (!full) return choose(Math.max(0, Math.min(clips.length - 1, picked + dir)), 0, !video.current?.paused);
    const at = full.start + (video.current?.currentTime ?? now) * 1000;
    const parts = clips.map((c, i) => ({ c, i })).filter(({ c }) => c !== full && !c.assist);
    const target = dir > 0 ? parts.find(({ c }) => c.start > at + 500) : [...parts].reverse().find(({ c }) => c.start < at - 2000);
    if (target) choose(target.i, 0, !video.current?.paused);
  }

  function seekMatch(at: number) {
    if (full) return choose(clips.indexOf(full), Math.max(0, Math.min((full.end - full.start) / 1000, (at - full.start) / 1000)), playing);
    const inside = clips.findIndex(c => at >= c.start && at <= c.end);
    const index = inside >= 0 ? inside : clips.findIndex(c => c.start > at);
    const target = index >= 0 ? index : clips.length - 1;
    choose(target, inside >= 0 ? (at - clips[target].start) / 1000 : 0, playing);
  }

  /** Round games (Valorant, CS2): jump to the start of a round, in the full
   * recording or in the first clip that shows it. */
  function goToRound(r: { start: number; end: number }) {
    const play = !video.current?.paused;
    if (full && r.start >= full.start && r.start <= full.end) return choose(clips.indexOf(full), (r.start - full.start) / 1000, play);
    const covering = clips.findIndex((c) => c !== full && c.start <= r.start && c.end > r.start);
    if (covering >= 0) return choose(covering, (r.start - clips[covering].start) / 1000, play);
    const inside = clips.findIndex((c) => c !== full && c.start >= r.start && c.start < r.end);
    if (inside >= 0) choose(inside, 0, play);
  }

  function stepRound(dir: 1 | -1) {
    if (!rounds.length) return;
    const at = sourceStart + (video.current?.currentTime ?? now) * 1000;
    // The round the playhead is in, or the last one that started before it.
    let here = -1;
    rounds.forEach((r, i) => { if (r.start <= at) here = i; });
    goToRound(rounds[Math.max(0, Math.min(rounds.length - 1, here + dir))]);
  }

  function togglePlay() {
    const v = video.current;
    if (!v) return;
    if (v.paused) {
      keepPlaying.current = true;
      void v.play().catch(() => {});
    } else v.pause();
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target instanceof Element ? e.target : document.body;
      if (document.querySelector('[aria-modal="true"]') || target.closest("input, textarea, select, [contenteditable=true]")) return;
      // Space is play / pause, even on a focused sidebar row or toolbar
      // button: pressing those again only re-seeked, so after clicking a
      // kill the video could not be paused from the keyboard. The audio
      // mixer keeps Space for its own buttons.
      if (e.key === " " && target.closest(".mv-mixer-panel")) return;
      if (e.key === "Escape") { e.preventDefault(); if (document.fullscreenElement) void document.exitFullscreen().catch(() => {}); else if (big) setBig(false); else onBack(); }
      else if (e.key === "f" || e.key === "F") { e.preventDefault(); setBig((b) => !b); }
      else if (e.key === " ") { e.preventDefault(); if (!e.repeat) togglePlay(); }
      // Arrows seek 5 s (Shift: 30 s) from anywhere; a focused timeline
      // slider keeps its own fine 0.1 s nudge (skipped above). Alt+arrow is
      // the kill overview's jump between kills.
      else if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && !e.altKey && !e.ctrlKey && !e.metaKey) {
        e.preventDefault();
        const step = (e.shiftKey ? 30000 : 5000) * (e.key === "ArrowRight" ? 1 : -1);
        seekMatch(sourceStart + (video.current?.currentTime ?? 0) * 1000 + step);
      }
      // Round games step by round; one-game titles by clip.
      else if (e.key === "[" || e.key === "]") { e.preventDefault(); if (rounds.length) stepRound(e.key === "]" ? 1 : -1); else jump(e.key === "]" ? 1 : -1); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (!run || !current) {
    return (
      <section className="st-session-view st-mv">
        <header className="st-mv-head"><button className="st-ghost" onClick={onBack}><ArrowLeft size={14} /> Library</button></header>
        <p className="st-session-note st-mv-empty">{hidden.length?"All highlights are dismissed. Your recordings are still in the library.":"These clips are no longer in the library."}</p>{hidden.length>0&&<button className="st-ghost" onClick={restore}>Restore dismissed highlights</button>}
      </section>
    );
  }

  const nowAt = sourceStart + now * 1000;
  // The score shows once, in the Rounds stat, when there is one.
  const scoreInStats = rounds.some((r) => r.result);
  const title = withoutResult(run.label.split(" · ").slice(1).join(" · ") || run.label)
    .split(" · ").filter((part) => !(scoreInStats && /^\d+\s*[–-]\s*\d+$/.test(part))).join(" · ");
  const champion = run.playerStats?.champion ?? undefined;
  const playerFacts = matchPlayerFacts(run.playerStats);
  // What's on screen: over a full recording, the clip the playhead is in
  // (or the recording itself between clips).
  const activeIdx = playingHighlightIndex(clips, picked, nowAt);
  const active = clips[activeIdx] ?? current;
  const currentRound = rounds.find((r) => nowAt >= r.start && nowAt < r.end) ?? [...rounds].reverse().find((r) => r.start <= nowAt);
  // Keep the playing round (or clip) in view in the sidebar as play moves on.
  // The kill playing now: from 3 s before it until 3 s before the next.
  // The kill feed: kills (players only, unless mobs are asked for) and the
  // deaths, assists and revives between them, in time order.
  const split = /hunger/i.test(game) || moments.some((m) => m.kind === "player");
  const feed = [
    ...kills.map((k, n) => ({ at: k.at, kill: k, number: n + 1, kind: (split ? (isPlayerKill(k.at, moments) ? "player" : "mob") : "kill") as MomentKind | "mob" | "kill" }))
      .filter((f) => !split || showMobs || f.kind === "player"),
    ...visibleMoments(moments, hiddenMarks).filter((m) => m.kind !== "player").map((m) => ({ at: m.at, kill: null, number: 0, kind: m.kind as MomentKind | "mob" | "kill" })),
  ].sort((a, b) => a.at - b.at);
  const feedPlayers = split ? kills.filter((k) => isPlayerKill(k.at, moments)).length : 0;
  // The entry playing now: from 3 s before it until 3 s before the next.
  const currentKill = feed.findIndex((f, n) => nowAt >= f.at - 3000 && nowAt < (feed[n + 1]?.at ?? f.at + 8000) - 3000);
  const sideNow = `${runIndex}:${rounds.length ? currentRound?.number : feed.length ? currentKill : activeIdx}`;
  if (sideKey.current !== sideNow) {
    sideKey.current = sideNow;
    requestAnimationFrame(() => side.current?.querySelector<HTMLElement>(".current")?.scrollIntoView({ block: "nearest" }));
  }
  // Highlight entries retain their original playback indices.
  const parts = clips.map((c, i) => ({ c, i })).filter(({ c }) => c !== full && !c.assist);
  const browsable = parts.length ? parts : clips.map((c, i) => ({ c, i })).filter(({ c }) => !c.assist);
  const assistParts = clips.map((c, i) => ({ c, i })).filter(({ c }) => c.assist);
  const showAssists = highlightTab === "assists" && assistParts.length > 0;
  const shown = showAssists ? assistParts : browsable;
  const multiOnly = multikillsOnly && !showAssists;
  const matching = (list: { c: MatchClip; i: number }[], multi: boolean) => new Set(list.filter(({ c }) => matchesHighlightSearch(c.clip.name, c.title, (c.markerTimes ?? markers[c.clip.path])?.length ?? 0, highlightSearch, multi, run.clockStart ? `${gameClock(c.start)} in game` : clock(c.start))).map(({ i }) => i));
  // Ranges on the timeline follow the open tab; kill pins follow the kill highlights.
  const visibleIndices = matching(shown, multiOnly);
  const killIndices = showAssists ? matching(browsable, multikillsOnly) : visibleIndices;
  const filtering = highlightSearch.trim().length > 0 || multikillsOnly;
  const overviewKills = kills.filter(k => !filtering || (k.highlightIndex != null ? killIndices.has(k.highlightIndex) : !parts.length && killIndices.has(k.i)));

  return (
    <section ref={root} aria-label={`${game} match`}
      className={`st-session-view st-mv ${big ? "theater" : (LAYOUT_PARTS.filter(([key]) => !layout[key]).map(([key]) => `hide-${key}`).join(" ") + (layout.sideW ? " sized-side" : "") + (layout.stageH ? " sized-stage" : ""))}`}
      style={big ? undefined : { "--mv-side-w": layout.sideW ? `${layout.sideW}px` : undefined, "--mv-stage-h": layout.stageH ? `${layout.stageH}px` : undefined } as React.CSSProperties}>
      {/* One band: who you played, how it went, and the match facts. */}
      <header className="st-mv-head">
        <button className="st-ghost" onClick={onBack}><ArrowLeft size={14} /> Library</button>
        <div className="st-mv-title">
          {champion ? <ChampionIcon name={champion} size={36} fallback={icon} /> : icon}
          <h1>{champion ?? game}<span>{champion ? `${game} · ${title}` : title}</span></h1>
          {run.result && <span className={`mv-result-chip ${run.result}`}>{RESULT[run.result]}</span>}
        </div>
        <dl className="st-mv-stats">
          {playerFacts.map(({ label, value }) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}
          {rounds.length > 0 && (
            <div>
              <dt>Rounds</dt>
              <dd>
                {rounds.some((r) => r.result)
                  ? `${rounds.filter((r) => r.result === "won").length}–${rounds.filter((r) => r.result === "lost").length}`
                  : rounds.length}
              </dd>
            </div>
          )}
          {/* K / D / A already counts the kills. */}
          {!playerFacts.some((f) => f.label === "K / D / A") && <div><dt>Kills</dt><dd>{kills.length}</dd></div>}
          <div><dt>Length</dt><dd>{span.total >= 3_600_000 ? `${(span.total / 3_600_000).toFixed(1)} h` : `${Math.max(1, Math.round(span.total / 60_000))} min`}</dd></div>
          <div className="st-mv-played"><dt>{run.playerStats && !run.playerStats.finalized ? "Last live snapshot" : "Played"}</dt><dd>{formatDate(span.start, { month: "short", day: "numeric" })}, {clock(span.start)}</dd></div>
        </dl>
      </header>

      {runs.length > 1 && (
        <nav className="st-mv-tabs" aria-label={`${game} matches`}>
          {runs.map((r, i) => {
            // Matches of one mode read alike; lead with what differs.
            const p = r.playerStats;
            const kda = p && p.kills != null && p.deaths != null && p.assists != null ? `${p.kills} / ${p.deaths} / ${p.assists}` : null;
            const started = r.clips.length ? clock(Math.min(...r.clips.map((c) => c.start))) : "";
            return (
              <button key={r.key} className={i === runIndex ? "active" : ""} aria-current={i === runIndex ? "true" : undefined} onClick={() => setRunIndex(i)}>
                {p?.champion && <ChampionIcon name={p.champion} size={28} />}
                <span>
                  <strong>{p?.champion ?? withoutResult(r.label.split(" · ").slice(1).join(" · ") || r.label)}{r.result && <em className={r.result}>{RESULT[r.result]}</em>}</strong>
                  <small>{[kda, started, kda ? null : r.meta].filter(Boolean).join(" · ")}</small>
                </span>
              </button>
            );
          })}
        </nav>
      )}

      <div className="st-mv-stage" ref={stageRef} onClick={(e) => { if (big && e.target === e.currentTarget) setBig(false); }}>
      <div className="st-mv-player" title={big ? undefined : "Double-click to enlarge (f)"}>
        <button type="button" className="mv-enlarge" aria-label={big ? "Shrink player" : "Enlarge player"} title={big ? "Shrink (Esc, f)" : "Enlarge (f)"} onClick={() => setBig((b) => !b)}>
          {big ? <ArrowsIn size={16} weight="bold" /> : <ArrowsOut size={16} weight="bold" />}
        </button>
        {/* No poster attribute: it stays up until playback, and the small library
            thumbnail stretched to the player looked blurry. The decoded first
            frame shows instead; until then, a soft blurred backdrop. */}
        {source.thumb && frameFor !== source.clip.path && <img className="mv-poster" src={convertFileSrc(source.thumb)} alt="" aria-hidden="true" />}
        <video
          ref={video}
          key={source.clip.path}
          // CORS, or a boost through Web Audio would play silence.
          crossOrigin="anonymous"
          src={convertFileSrc(source.clip.path)}
          preload="auto"
          onLoadedData={() => setFrameFor(source.clip.path)}
          onCanPlay={() => setFrameFor(source.clip.path)}
          aria-label={`Playing ${full ? "the full match" : current.title}`}
          onClick={togglePlay}
          onDoubleClick={() => setBig((b) => !b)}
          onLoadedMetadata={(e) => {
            seekTarget.current = null;
            // The mixer needs the audio-track API (each track soloed on its own element).
            setMixerReady((tracksOf(e.currentTarget)?.length ?? 0) > 1);
            if(pendingSeek.current===null&&source.range)e.currentTarget.currentTime=source.range[0];
            if (pendingSeek.current !== null) {
              e.currentTarget.currentTime = pendingSeek.current;
              pendingSeek.current = null;
            }
            if (keepPlaying.current) void e.currentTarget.play().catch(() => {});
          }}
          onSeeked={(e) => {
            const v = e.currentTarget; const target = seekTarget.current;
            if (target !== null && Math.abs(v.currentTime - target) > 0.25) v.currentTime = target;
            else { seekTarget.current = null; setNow(v.currentTime); }
          }}
          onError={(e) => playerLog("video", `error ${e.currentTarget.error?.code}: ${e.currentTarget.error?.message ?? ""}`)}
          onTimeUpdate={(e) => {const v=e.currentTarget;if(v.seeking)return;seekTarget.current=null;setNow(v.currentTime);if(!full&&source.range&&v.currentTime>=source.range[1]){if(picked<clips.length-1)choose(picked+1,0,true);else v.pause();}}}
          onPlay={() => { setPlaying(true); videoBoost.current.resume(); }}
          onPause={() => setPlaying(false)}
          onEnded={() => {
            // Straight on into the next clip of the match.
            if (!full && picked < clips.length - 1) choose(picked + 1, 0, true);
          }}
        />
        {/* The video plays its default track (the mix) itself; separate elements only for any other mix. */}
        {/* Its key must differ from the <video>'s: siblings sharing a key made React
            leave a stray copy of the video behind on every mixer change (578 full-match
            decoders after 80 switches: tens of GB, and a second frame on screen). */}
        {playback.mode === "elements" && <TrackAudio key={`tracks:${source.clip.path}`} video={video} path={source.clip.path} tracks={playback.tracks} gain={gain} onPrep={setTrackPrep} />}
      </div>

      {/* Beside the video: rounds for round games, otherwise the kill feed
          (or the clips, when no kills were marked). */}
      {!big && layout.side && <div className="mv-resize mv-resize-x" role="separator" aria-orientation="vertical" aria-label="Resize kill feed" title="Drag to resize · double-click to reset"
        onPointerDown={dragResize((e, st) => ({ sideW: Math.round(Math.max(220, Math.min(st.width - 320, st.right - e.clientX))) }))}
        onDoubleClick={() => setLayout({ sideW: undefined })} />}
      <aside className="mv-side" ref={side} aria-label={rounds.length ? "Rounds" : kills.length ? "Kills" : "Clips"}>
        {rounds.length > 0 ? (
          <>
            <div className="mv-side-head">
              <span>Rounds</span>
              <span className="mono">{rounds.length}</span>
            </div>
            {rounds.map((r) => {
              const k = kills.filter((x) => x.at >= r.start && x.at < r.end).length;
              const clipped = parts.some(({ c }) => c.start < r.end && c.end > r.start);
              const isCurrent = currentRound?.number === r.number;
              return (
                <button key={r.number} type="button" className={`mv-round-row ${r.result ?? ""} ${isCurrent ? "current" : ""}`} aria-current={isCurrent ? "true" : undefined} onClick={() => goToRound(r)}>
                  <span className="mono mv-round-num">{r.number}</span>
                  <span className="mv-round-result">{r.result ? RESULT[r.result] : "—"}</span>
                  <span className="mv-round-kills">{k > 0 && <><Crosshair size={11} weight="bold" />{k}</>}</span>
                  <span className="mv-round-clip" title={clipped ? "Has a clip" : undefined}>{clipped && <FilmStrip size={12} />}</span>
                </button>
              );
            })}
            <div className="mv-round-sum">
              <div className="mv-round-pips" aria-hidden="true">
                {rounds.map((r) => <span key={r.number} className={`${r.result ?? ""} ${currentRound?.number === r.number ? "current" : ""}`} title={`Round ${r.number}${r.result ? `: ${RESULT[r.result]}` : ""}`} />)}
              </div>
              <span>
                {rounds.some((r) => r.result)
                  ? `${rounds.filter((r) => r.result === "won").length} won · ${rounds.filter((r) => r.result === "lost").length} lost`
                  : `${rounds.length} rounds`}
                {kills.length > 0 && ` · ${kills.length} ${kills.length === 1 ? "kill" : "kills"}`}
              </span>
            </div>
          </>
        ) : kills.length > 0 || moments.length > 0 ? (
          <>
            <div className="mv-side-head">
              <span>Kill feed</span>
              {split ? (
                <span className="mv-feed-filter" role="group" aria-label="Which kills to show">
                  <button type="button" aria-pressed={!showMobs} onClick={() => setShowMobs(false)}>Players <small>{feedPlayers}</small></button>
                  <button type="button" aria-pressed={showMobs} onClick={() => setShowMobs(true)}>All <small>{kills.length}</small></button>
                </span>
              ) : <span className="mono">{kills.length}</span>}
            </div>
            {split && !showMobs && feedPlayers === 0 && <p className="mv-feed-empty">No player kills this match. <button type="button" onClick={() => setShowMobs(true)}>Show mob kills</button></p>}
            {feed.map((f, n) => {
              const isCurrent = n === currentKill;
              const k = f.kill;
              const index = k ? k.highlightIndex ?? k.i : -1;
              const owner = k ? clips[index] : null;
              const label = k ? (f.kind === "player" ? "Player kill" : f.kind === "mob" ? "Mob kill" : "Kill") : MOMENT_NAMES[f.kind as MomentKind];
              return (
                <button key={`${f.kind}-${f.at}-${n}`} type="button" className={`mv-kill-row ${f.kind} ${isCurrent ? "current" : ""}`} aria-current={isCurrent ? "true" : undefined}
                  onClick={() => { if (k && owner) { const offset = (k.at - owner.start) / 1000 - 3; choose(index, full ? offset : Math.max(0, offset), playing); } else seekMatch(f.at - 3000); }}>
                  <span className="mono mv-kill-time">{gameClock(f.at)}</span>
                  {k ? (f.kind === "player" ? <User size={12} weight="bold" className="mv-kill-mark" /> : <Crosshair size={12} weight="bold" className="mv-kill-mark" />) : <span className="mv-kill-mark"><MomentIcon kind={f.kind as MomentKind} size={12} /></span>}
                  <span className="mv-kill-text">{label}{k ? ` ${f.number}` : ""}</span>
                  {k && k.highlightIndex != null && owner && owner !== full && <span className="mv-kill-clip"><FilmStrip size={12} />{owner.title.split(" · ").slice(1).join(" · ") || owner.title}</span>}
                </button>
              );
            })}
          </>
        ) : (
          <>
            <div className="mv-side-head">
              <span>Clips</span>
              <span className="mono">{browsable.length}</span>
            </div>
            {browsable.map(({ c, i }) => (
              <button key={c.id ?? c.clip.path} type="button" className={`mv-clip-row ${i === activeIdx ? "current" : ""}`} aria-current={i === activeIdx ? "true" : undefined} onClick={() => choose(i, 0, true)}>
                {c.thumb ? <img src={convertFileSrc(c.thumb)} alt="" draggable={false} /> : <span className="mv-clip-blank" />}
                <span className="mv-clip-text"><strong>{c.full ? "Full match" : c.title}</strong><small>{run.clockStart ? `${gameClock(c.start)} in game` : clock(c.start)}</small></span>
              </button>
            ))}
          </>
        )}
      </aside>
      </div>
      {!big && <div className="mv-resize mv-resize-y" role="separator" aria-orientation="horizontal" aria-label="Resize player" title="Drag to resize · double-click to reset"
        onPointerDown={dragResize((e, st) => ({ stageH: Math.round(Math.max(180, Math.min(window.innerHeight - 120, e.clientY - st.top))) }))}
        onDoubleClick={() => setLayout({ stageH: undefined })} />}

      {/* Same toolbar as the editor: clock, what's playing, transport, actions. */}
      <div className="tx-bar st-mv-bar">
        <span className="tx-clock mono">{mmss(now)}</span>
        <span className="tx-total mono">/ {mmss((source.end - source.start) / 1000)}</span>
        <span className="st-mv-now">
          <strong>{active === full ? "Full match" : active.title}</strong>
          {!full && <> · clip {picked + 1} of {clips.length}</>}
        </span>
        <div className="tx-controls">
          <button type="button" className="tx-btn" aria-label="Previous clip" title="Previous clip ([)" disabled={!full && picked <= 0} onClick={() => jump(-1)}><SkipBack size={14} weight="fill" /></button>
          <button type="button" className="tx-btn tx-play" aria-label={playing ? "Pause" : "Play"} title="Play / pause (Space)" onClick={togglePlay}>
            {playing ? <Pause size={14} weight="fill" /> : <Play size={14} weight="fill" />}
          </button>
          <button type="button" className="tx-btn" aria-label="Next clip" title="Next clip (])" disabled={!full && picked >= clips.length - 1} onClick={() => jump(1)}><SkipForward size={14} weight="fill" /></button>
        </div>
        {/* Outside the app the audio-track API is missing: show the mixer anyway for design work. */}
        {roles.length > 1 && (mixerReady || !isTauri) && (() => {
          const tracks = trackLabels(roles);
          const heard = tracks.filter((t) => keep.has(t.i));
          return (
            <div className="mv-mixer" ref={mixerRef}>
              <button type="button" className="mv-track" aria-expanded={mixerOpen} aria-haspopup="dialog" title="Audio tracks: choose what to hear and how loud" onClick={() => setMixerOpen((o) => !o)}>
                {heard.length ? <SpeakerHigh size={13} weight="fill" /> : <SpeakerSlash size={13} />}
                <span>{heard.length ? heard.map((t) => t.label).join(" + ") : "muted"}</span>
              </button>
              {mixerOpen && (
                <div className="mv-mixer-panel" role="dialog" aria-label="Audio tracks">
                  <div className="mv-mixer-head"><span>Audio tracks</span><small>{tracks.length} in file</small></div>
                  {tracks.map(({ i, label, role, Icon }) => {
                    const on = keep.has(i);
                    const vol = gain[i] ?? 1;
                    return (
                      <div key={i} className={`mv-mixer-row ${on ? "on" : "off"}`} title={role === "mix" ? "The mix already holds every other track: hearing it mutes them." : role === "desktop" ? "Desktop already holds game, voice chat and other apps." : undefined}>
                        <button type="button" className="mv-mixer-mute" aria-pressed={on} aria-label={on ? `Mute ${label}` : `Hear ${label}`} title={on ? `Mute ${label}` : `Hear ${label}`} onClick={() => hearTrack(i, !on)}>
                          <Icon size={14} weight={on ? "fill" : "regular"} />
                        </button>
                        <span className="mv-mixer-name">{label}<small>A{i + 1}</small></span>
                        <input type="range" min={0} max={MAX_GAIN} step={0.05} list="mv-gain-ticks" value={vol} aria-label={`${label} volume`} aria-valuetext={`${Math.round(vol * 100)} percent`} title="Double-click resets to 100%" onDoubleClick={() => setTrackVolume(i, 1)} onChange={(e) => setTrackVolume(i, Number(e.target.value))} />
                        <span className={`mv-mixer-pct mono ${on && vol > 1 ? "boost" : ""}`}>{on ? `${Math.round(vol * 100)}%` : "off"}</span>
                      </div>
                    );
                  })}
                  <datalist id="mv-gain-ticks"><option value={1} /></datalist>
                  {playback.mode === "elements" && trackPrep === "preparing" && <p className="mv-mixer-note" role="status">Preparing tracks... the first time takes a few seconds for a long match.</p>}
                  <p className="mv-mixer-note">Mix holds every track, so it plays alone. Up to 200% for quiet recordings. Saved for this recording.</p>
                </div>
              )}
            </div>
          );
        })()}
        {rounds.length > 0 && (
          <div className="mv-round-step" role="group" aria-label="Rounds">
            <button type="button" className="tx-btn" aria-label="Previous round" title="Previous round ([)" onClick={() => stepRound(-1)}><CaretLeft size={13} weight="bold" /></button>
            <span className="mono">{currentRound ? <>Round {currentRound.number}<small> of {rounds[rounds.length - 1].number}</small></> : `${rounds.length} rounds`}</span>
            <button type="button" className="tx-btn" aria-label="Next round" title="Next round (])" onClick={() => stepRound(1)}><CaretRight size={13} weight="bold" /></button>
          </div>
        )}
        {!big && (
          <div className="mv-layout" ref={layoutRef}>
            <button type="button" className="tx-btn" aria-label="Layout" aria-expanded={layoutOpen} aria-haspopup="dialog" title="Layout: show or hide sections" onClick={() => setLayoutOpen((o) => !o)}><Layout size={14} /></button>
            {layoutOpen && (
              <div className="mv-layout-panel" role="dialog" aria-label="Layout">
                <div className="mv-mixer-head"><span>Show</span></div>
                {LAYOUT_PARTS.map(([key, label]) => (
                  <label key={key} className="mv-layout-row">
                    <input type="checkbox" checked={layout[key]} onChange={(e) => setLayout({ [key]: e.target.checked })} />
                    <span>{label}</span>
                  </label>
                ))}
                <button type="button" className="mv-layout-reset" onClick={() => { setLayoutNow(LAYOUT_DEFAULT); localStorage.removeItem("mv.layout"); }}>Reset layout</button>
                <p className="mv-mixer-note">Drag the edges of the player and side panel to resize them.</p>
              </div>
            )}
          </div>
        )}
        <button type="button" className="tx-toggle" aria-pressed={big} title={big ? "Back to the match view (Esc, f)" : "Enlarge the player (f, double-click)"} onClick={() => setBig((b) => !b)}>
          {big ? <ArrowsIn size={13} /> : <ArrowsOut size={13} />} {big ? "Shrink" : "Enlarge"}
        </button>
        {big && <button type="button" className="tx-btn" aria-label="Fullscreen" title="Fullscreen" onClick={toggleFullscreen}><CornersOut size={14} /></button>}
        <button type="button" className="tx-toggle" aria-pressed={starred(active.clip.path)} onClick={() => onStar(active.clip)}>
          <Star size={13} weight={starred(active.clip.path) ? "fill" : "regular"} /> {starred(active.clip.path) ? "Starred" : "Star"}
        </button>
        {onShare && active !== full && (
          <button type="button" className="tx-toggle" disabled={shareLabel !== "Share"} title="Upload this highlight and copy a link that plays in Discord and browsers" onClick={() => onShare(active.clip, active.range)}>
            <ShareNetwork size={13} /> {shareLabel ?? "Share"}
          </button>
        )}
        <button type="button" className="tx-toggle" onClick={() => onEdit(active.clip, active.range)}><Scissors size={13} /> {active === full ? "Edit match" : "Edit clip"}</button>
      </div>

      <KillOverview key={`overview-${run.key}`} clips={clips} events={overviewKills} allCount={kills.length}
        start={span.start} end={span.end} zero={zero} moments={moments} versus={split} showMobs={showMobs} onShowMobs={setShowMobs} hiddenMarks={hiddenMarks} onToggleMark={toggleMark} nowAt={nowAt} activeIndex={activeIdx} visibleIndices={visibleIndices} rounds={rounds}
        onChoose={event => {
          const index = event.highlightIndex ?? event.i;
          const offset = (event.at - clips[index].start) / 1000 - 3;
          choose(index, full ? offset : Math.max(0, offset), playing);
        }} onSeek={seekMatch} />
      {curationError&&<p className="curation-error" role="alert">{curationError}</p>}
      <HighlightStrip onDismiss={c=>saveDecision({...decisions,[highlightKey(c)]:{...decisions[highlightKey(c)],dismissed:true}})} onAdjust={(c,range)=>saveDecision({...decisions,[highlightKey(c)]:{...decisions[highlightKey(c)],range}})} sourceDuration={c=>{const source=rawClips.find(p=>p.full&&p.clip.path===c.clip.path);return source?(source.end-source.start)/1000:(rawClips.find(p=>highlightKey(p)===highlightKey(c))!.end-rawClips.find(p=>highlightKey(p)===highlightKey(c))!.start)/1000;}} key={run.key} clips={shown}
        tab={assistParts.length ? { assists: showAssists, kills: browsable.filter(({ c }) => !c.full).length, assistCount: assistParts.length, onChange: (assists) => setHighlightTab(assists ? "assists" : "kills") } : undefined}
        activeIndex={activeIdx} nowAt={nowAt} markers={markers}
        search={highlightSearch} multikillsOnly={multiOnly} onSearchChange={setHighlightSearch} onMultikillsOnlyChange={setMultikillsOnly}
        timeLabel={(ms) => run.clockStart ? `${gameClock(ms)} in game` : clock(ms)}
        actions={<>
          {hidden.length>0&&<button type="button" onClick={restore}>Restore {hidden.length} dismissed</button>}
          {onMontage&&!showAssists&&parts.length>=2&&<button type="button" title={`Queue a montage of ${parts.length} highlights`} onClick={()=>onMontage(parts.map(p=>p.c))}><FilmStrip size={13} /> Montage</button>}
        </>}
        onChoose={(index, at = 0) => choose(index, at, true)} />
    </section>
  );
}
