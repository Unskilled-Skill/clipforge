// How the match view plays a recording's audio tracks, kept apart from React
// so it can be tested: which tracks need their own hidden <audio> element,
// how loud each may play, and a pool that owns those elements.
//
// The video plays its default track (A1, the mix) by itself. Turning the mix
// down only needs the video's own volume; a hidden element per track is for
// mixes the video can't play (game + mic, say). Every hidden element streams
// the whole multi-GB recording a second time and switches tracks through
// WebView2's experimental audio-track API, so none is made that isn't needed,
// and each one is torn down for certain when it's no longer heard.

/// A volume for a media element: 0-1. Missing or broken values play at full
/// volume; nothing ever boosts past 1.
export function clampGain(v: number | undefined | null): number {
  if (v == null || !Number.isFinite(v)) return 1;
  return Math.max(0, Math.min(1, v));
}

export type TrackPlayback =
  /** The video plays its own default track at this gain (0 = silent, up to MAX_GAIN). */
  | { mode: "video"; volume: number }
  /** Hidden elements play these tracks; the video stays muted. */
  | { mode: "elements"; tracks: number[] };

/// What to play for the heard stream indices `keep` with per-stream `gain`.
export function trackPlayback(keep: Iterable<number>, gain: Record<number, number> = {}, trackCount = 0): TrackPlayback {
  const heard = [...new Set(keep)].filter((t) => Number.isInteger(t) && t >= 0).sort((a, b) => a - b);
  if (heard.length === 0) return { mode: "video", volume: 0 };
  if (trackCount <= 1 || (heard.length === 1 && heard[0] === 0)) return { mode: "video", volume: clampBoost(gain[0]) };
  return { mode: "elements", tracks: heard };
}

/// The parts of a media element the pool uses (a real HTMLAudioElement in the
/// app, a stub in tests).
export interface PoolMedia {
  pause(): void;
  removeAttribute(name: string): void;
  load(): void;
  remove(): void;
}

let poolLive = 0;
/** Media elements alive across every pool (for the leak log and tests). */
export const livePoolElements = () => poolLive;

/// One media element per track, made once and reused, released for certain.
/// React refs are nulled before effect cleanups run, so cleanup that reads
/// refs misses the elements: the pool keeps its own list instead.
export class MediaPool<T extends PoolMedia> {
  private readonly els = new Map<number, T>();
  private readonly create: (track: number) => T;
  constructor(create: (track: number) => T) {
    this.create = create;
  }

  /** The element for `track`, created on first use. */
  get(track: number): T {
    let el = this.els.get(track);
    if (!el) {
      el = this.create(track);
      this.els.set(track, el);
      poolLive++;
    }
    return el;
  }

  has(track: number): boolean {
    return this.els.has(track);
  }

  all(): T[] {
    return [...this.els.values()];
  }

  entries(): [number, T][] {
    return [...this.els.entries()];
  }

  /** Keep elements for exactly these tracks: make missing ones, release the rest. */
  sync(tracks: Iterable<number>): T[] {
    const want = new Set(tracks);
    for (const t of [...this.els.keys()]) if (!want.has(t)) this.release(t);
    return [...want].map((t) => this.get(t));
  }

  /** Stop the element and drop its stream (a paused element still holds one). */
  release(track: number): void {
    const el = this.els.get(track);
    if (!el) return;
    this.els.delete(track);
    poolLive--;
    try {
      el.pause();
      el.removeAttribute("src");
      el.load();
    } finally {
      el.remove();
    }
  }

  releaseAll(): void {
    for (const t of [...this.els.keys()]) this.release(t);
  }
}

// --- Boost past 100% --------------------------------------------------------
//
// A media element's volume stops at 1. Louder needs Web Audio: the element
// feeds a gain node, then a limiter so a boosted track can't clip the
// speakers. An element can be captured by Web Audio only once in its life,
// and from then on plays only through that graph, so:
//   - no graph is built until a gain above 100% is first asked for (most
//     people never boost; their playback never touches Web Audio);
//   - once built, slider moves only change gain.value, never the graph;
//   - one AudioContext for the whole app, never closed (closing it would
//     silence every element still captured by it); released elements just
//     disconnect.
// Elements must load with crossOrigin="anonymous": Tauri's asset protocol
// sends Access-Control-Allow-Origin for the window, and without CORS the
// graph would carry silence.

/// Top of the volume sliders, as a gain: 200%.
export const MAX_GAIN = 2;

/// A slider gain for playback or export: 0 to MAX_GAIN. Missing or broken
/// values play at 100%.
export function clampBoost(v: number | undefined | null): number {
  if (v == null || !Number.isFinite(v)) return 1;
  return Math.max(0, Math.min(MAX_GAIN, v));
}

type Param = { value: number };
interface BoostNode {
  connect(to: never): unknown;
  disconnect(): void;
}
/// The parts of an AudioContext the booster uses (a stub in tests).
export interface BoostContext {
  readonly state: string;
  readonly destination: unknown;
  resume(): Promise<void>;
  createMediaElementSource(el: never): BoostNode;
  createGain(): BoostNode & { gain: Param };
  createDynamicsCompressor(): BoostNode & { threshold: Param; knee: Param; ratio: Param; attack: Param; release: Param };
}

type Graph = { ctx: BoostContext; nodes: BoostNode[]; gain: Param };

let shared: BoostContext | null = null;
/// The app's one AudioContext, made on first boost.
export function sharedAudioContext(): BoostContext | null {
  if (!shared) {
    const Ctx = (globalThis as { AudioContext?: new () => BoostContext }).AudioContext;
    if (!Ctx) return null;
    shared = new Ctx();
  }
  return shared;
}

/// Volume control for media elements that can go past 100%: one Web Audio
/// graph per element, built on first boost, then only its gain changes.
export class Booster<E extends { volume: number }> {
  private readonly graphs = new Map<E, Graph>();
  private readonly context: () => BoostContext | null;
  private readonly log: (msg: string) => void;
  constructor(context: () => BoostContext | null = sharedAudioContext, log: (msg: string) => void = () => {}) {
    this.context = context;
    this.log = log;
  }

  /** Play `el` at `value` (1 = 100%, clamped to 0..MAX_GAIN). */
  set(el: E, value: number | undefined | null): void {
    const g = clampBoost(value);
    const graph = this.graphs.get(el) ?? (g > 1 ? this.build(el) : null);
    if (!graph) {
      el.volume = Math.min(1, g);
      return;
    }
    el.volume = 1;
    graph.gain.value = g;
    if (graph.ctx.state === "suspended") void graph.ctx.resume().catch(() => {});
  }

  /** Wake the context (it starts suspended without a user gesture). */
  resume(): void {
    for (const { ctx } of this.graphs.values()) {
      if (ctx.state === "suspended") void ctx.resume().catch(() => {});
      return;
    }
  }

  has(el: E): boolean {
    return this.graphs.has(el);
  }

  get size(): number {
    return this.graphs.size;
  }

  private build(el: E): Graph | null {
    const ctx = this.context();
    if (!ctx) { this.log("boost unavailable: no Web Audio"); return null; }
    const nodes: BoostNode[] = [];
    try {
      const source = ctx.createMediaElementSource(el as never);
      nodes.push(source);
      const gain = ctx.createGain();
      nodes.push(gain);
      // A brick-wall-ish limiter: transparent below -1 dBFS.
      const limiter = ctx.createDynamicsCompressor();
      nodes.push(limiter);
      limiter.threshold.value = -1;
      limiter.knee.value = 0;
      limiter.ratio.value = 20;
      limiter.attack.value = 0.002;
      limiter.release.value = 0.1;
      source.connect(gain as never);
      gain.connect(limiter as never);
      limiter.connect(ctx.destination as never);
      const graph = { ctx, nodes, gain: gain.gain };
      this.graphs.set(el, graph);
      this.log(`boost graph built (${this.graphs.size} boosted, context ${ctx.state})`);
      return graph;
    } catch (e) {
      this.log(`boost failed, staying at 100%: ${e instanceof Error ? e.message : String(e)}`);
      // Already captured, or no Web Audio: stay at 100% at most.
      for (const n of nodes) try { n.disconnect(); } catch { /* not connected */ }
      return null;
    }
  }

  /** Disconnect `el`'s graph. Only for an element being thrown away: once
   *  captured, it is silent without its graph. */
  release(el: E): void {
    const graph = this.graphs.get(el);
    if (!graph) return;
    this.graphs.delete(el);
    for (const n of graph.nodes) try { n.disconnect(); } catch { /* not connected */ }
  }

  /** Release every element `gone` says is thrown away. */
  releaseWhere(gone: (el: E) => boolean): void {
    for (const el of [...this.graphs.keys()]) if (gone(el)) this.release(el);
  }
}

/** What TrackSync reads from the video. It never writes the video: the video
 *  is the one clock, track players follow it. */
export interface SyncClock {
  readonly currentTime: number;
  readonly paused: boolean;
  readonly seeking: boolean;
  readonly playbackRate: number;
  readonly readyState: number;
  addEventListener(type: string, fn: () => void): void;
  removeEventListener(type: string, fn: () => void): void;
}

/** A track player that follows the clock. */
export interface SyncFollower {
  currentTime: number;
  playbackRate: number;
  readonly paused: boolean;
  readonly seeking: boolean;
  readonly readyState: number;
  play(): Promise<void> | void;
  pause(): void;
}

export interface SyncTimers {
  now(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(id: unknown): void;
  setInterval(fn: () => void, ms: number): unknown;
  clearInterval(id: unknown): void;
}

const realTimers: SyncTimers = {
  now: () => performance.now(),
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (id) => clearTimeout(id as ReturnType<typeof setTimeout>),
  setInterval: (fn, ms) => setInterval(fn, ms),
  clearInterval: (id) => clearInterval(id as ReturnType<typeof setInterval>),
};

/** Drift a track player may have before it is seeked back into step. */
export const SYNC_TOLERANCE = 0.3;
/** After a video seek, wait this long for the next one before moving the
 *  track players: a timeline drag fires dozens of seeks a second, and each
 *  track seek is a fresh read of the whole recording. */
export const SYNC_SETTLE_MS = 250;
/** A player just seeked is not re-seeked for drift until this has passed:
 *  one that lands late would otherwise read as drift and seek forever. */
export const SYNC_COOLDOWN_MS = 3000;

/// Keeps track players in step with a video: play, pause, speed, seeks once a
/// drag settles, and drift beyond SYNC_TOLERANCE (at most once per cooldown).
export class TrackSync<F extends SyncFollower> {
  private readonly clock: SyncClock;
  private readonly followers: () => F[];
  private readonly timers: SyncTimers;
  private readonly log: (msg: string) => void;
  private readonly lastSeek = new WeakMap<F, number>();
  private settle: unknown = null;
  private drift: unknown = null;
  private readonly off: (() => void)[] = [];

  constructor(clock: SyncClock, followers: () => F[], opts: { timers?: SyncTimers; log?: (msg: string) => void } = {}) {
    this.clock = clock;
    this.followers = followers;
    this.timers = opts.timers ?? realTimers;
    this.log = opts.log ?? (() => {});
    const on = (type: string, fn: () => void) => {
      clock.addEventListener(type, fn);
      this.off.push(() => clock.removeEventListener(type, fn));
    };
    on("play", () => this.play());
    on("playing", () => this.play());
    on("pause", () => this.pauseAll());
    on("waiting", () => this.pauseAll());
    // A seek under way: hold the players (they'd play the old spot) and wait.
    on("seeking", () => { this.cancelSettle(); this.pauseAll(); });
    on("seeked", () => this.scheduleSettle());
    on("ratechange", () => { for (const f of this.followers()) f.playbackRate = clock.playbackRate; });
    // Drift is only judged on steady playback: never while the video is
    // seeking, buffering (readyState < 3) or settling, nor while a player is
    // still seeking from the last correction.
    this.drift = this.timers.setInterval(() => {
      if (clock.paused || clock.seeking || clock.readyState < 3 || this.settle != null) return;
      if (this.followers().some((f) => f.seeking)) return;
      this.align(false);
    }, 1000);
    if (!clock.paused) this.play();
  }

  /** Bring a newly ready player to the clock. */
  join(f: F): void {
    f.playbackRate = this.clock.playbackRate;
    this.seek(f, "join");
    if (!this.clock.paused && !this.clock.seeking) void Promise.resolve(f.play()).catch(() => {});
  }

  /** Play/playing only resume the players: no seeks. The video says
   *  "playing" after every buffering stall and every step of a drag; seeking
   *  the players each time made them re-read the recording while the video
   *  starved, which stalled it again (waiting -> playing -> seek -> waiting).
   *  Seeks follow "seeked" (once settled), joins and real drift only. */
  private play(): void {
    if (this.clock.seeking || this.settle != null) return;
    for (const f of this.followers()) if (f.paused) void Promise.resolve(f.play()).catch(() => {});
  }

  private pauseAll(): void {
    for (const f of this.followers()) if (!f.paused) f.pause();
  }

  private scheduleSettle(): void {
    this.cancelSettle();
    this.settle = this.timers.setTimeout(() => {
      this.settle = null;
      if (this.clock.seeking) return;
      this.align(true);
      if (!this.clock.paused) this.play();
    }, SYNC_SETTLE_MS);
  }

  private cancelSettle(): void {
    if (this.settle != null) this.timers.clearTimeout(this.settle);
    this.settle = null;
  }

  /** `force`: after a seek settles, every player out of tolerance moves now.
   *  Otherwise (drift check) a player moves only once per cooldown. */
  private align(force: boolean): void {
    const now = this.timers.now();
    for (const f of this.followers()) {
      // Seeking, or nothing loaded yet: its time means nothing.
      if (f.seeking || f.readyState < 1) continue;
      const off = Math.abs(f.currentTime - this.clock.currentTime);
      if (off <= SYNC_TOLERANCE) continue;
      if (!force && now - (this.lastSeek.get(f) ?? -Infinity) < SYNC_COOLDOWN_MS) continue;
      this.seek(f, force ? "seek" : `drift ${off.toFixed(2)}s`);
    }
  }

  private seek(f: F, why: string): void {
    this.lastSeek.set(f, this.timers.now());
    if (why.startsWith("drift")) this.log(`resync ${why}`);
    f.currentTime = this.clock.currentTime;
  }

  dispose(): void {
    this.cancelSettle();
    if (this.drift != null) this.timers.clearInterval(this.drift);
    for (const off of this.off) off();
    this.off.length = 0;
    this.pauseAll();
  }
}
