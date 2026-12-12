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
  /** The video plays its own default track at this volume (0 = silent). */
  | { mode: "video"; volume: number }
  /** Hidden elements play these tracks; the video stays muted. */
  | { mode: "elements"; tracks: number[] };

/// What to play for the heard stream indices `keep` with per-stream `gain`.
export function trackPlayback(keep: Iterable<number>, gain: Record<number, number> = {}, trackCount = 0): TrackPlayback {
  const heard = [...new Set(keep)].filter((t) => Number.isInteger(t) && t >= 0).sort((a, b) => a - b);
  if (heard.length === 0) return { mode: "video", volume: 0 };
  if (trackCount <= 1 || (heard.length === 1 && heard[0] === 0)) return { mode: "video", volume: clampGain(gain[0]) };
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
