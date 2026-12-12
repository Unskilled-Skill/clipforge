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
  constructor(context: () => BoostContext | null = sharedAudioContext) {
    this.context = context;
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
    if (!ctx) return null;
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
      return graph;
    } catch {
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
