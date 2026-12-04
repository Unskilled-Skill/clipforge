import { formatDate } from "./format-date.ts";
import { clipKillCount } from "./clip-presentation.ts";
import { isEdit } from "./app-presentation.ts";
import type { ClipInfo, ThumbInfo, RecordingMetadata } from "./types.ts";
import { gameOf, isSession, formatSize } from "./app-presentation.ts";
import { gameName } from "./clip-presentation.ts";
import { matchLabel } from "./match-presentation.ts";
import {
  dateBucket,
  sessionIndices,
  sessionLabel,
  libraryRunKey,
  orderRunItems,
  runContentsLabel,
  recordingSessionKey,
  editSourceStem,
  placeEditsAfterSources,
} from "./library-groups.ts";
export function buildLibraryGroups(
  visibleClips: ClipInfo[],
  clips: ClipInfo[],
  sortBy: string,
  _thumbs: Record<string, ThumbInfo>,
  recordingMetadata: Record<string, RecordingMetadata>,
  markerCounts: Record<string, number>,
) {
  const items = visibleClips.map((c, i) => ({ c, i }));
  type Items = typeof items;
  type Group = {
    key: string;
    /** The time bucket or session (fold key), its header and summary. */
    date: string;
    recent: boolean;
    label: string;
    meta: string;
    dayItems: Items;
    /** One match, or one stretch of play in one game: its own fold. */
    runKey: string;
    runRecent: boolean;
    runGame: string;
    runLabel: string;
    runMeta: string;
    items: Items;
  };
  if (sortBy !== "newest" && sortBy !== "oldest" && sortBy !== "sessions") {
    return [
      {
        key: "all",
        date: "",
        recent: true,
        label: "",
        meta: "",
        dayItems: items,
        runKey: "",
        runRecent: true,
        runGame: "",
        runLabel: "",
        runMeta: "",
        items,
      },
    ] as Group[];
  }
  // Clips group by time bucket (days for the last week, then weeks,
  // months, years) or play session; inside that, by match when the game
  // reports one, otherwise by stretch of play in one game. Cleanup acts
  // on the whole bucket.
  const now = Date.now();
  const RUN_GAP_MS = 45 * 60 * 1000;
  const sessionOf =
    sortBy === "sessions"
      ? sessionIndices(items.map(({ c }) => c.modified_ms))
      : [];
  const sessionStart = new Map<number, number>();
  sessionOf.forEach((n, k) => sessionStart.set(n, items[k].c.modified_ms));
  const bucketOf = (k: number) => {
    if (sortBy !== "sessions") return dateBucket(items[k].c.modified_ms, now);
    const start = sessionStart.get(sessionOf[k]) ?? items[k].c.modified_ms;
    return {
      key: `s:${start}`,
      label: sessionLabel(start, now),
      recent: now - items[k].c.modified_ms < 7 * 86400000,
    };
  };
  const matchOf = (c: ClipInfo) =>
    recordingMetadata[c.path]?.matches.length === 1
      ? recordingMetadata[c.path].matches[0].info
      : null;
  const sessionFamilies = new Set(
    clips
      .filter((c) => isSession(c.name) || recordingMetadata[c.path]?.is_session)
      .map((c) => recordingSessionKey(c.name))
      .filter(Boolean),
  );
  const familyOf = (c: ClipInfo) => {
    const key = recordingSessionKey(c.name);
    return key && sessionFamilies.has(key) ? key : null;
  };
  const matchIdentity = (c: ClipInfo) => {
    const match = matchOf(c);
    return match ? libraryRunKey(gameOf(c), match.id, c.path) : familyOf(c);
  };
  const isRecording = (c: ClipInfo) =>
    isSession(c.name) || !!recordingMetadata[c.path]?.is_session;
  // A match stays whole: all its clips go where its latest clip falls,
  // even if the game ran past midnight or into a new week.
  const latestOfMatch = new Map<string, number>();
  items.forEach((it, k) => {
    const id = matchIdentity(it.c);
    const best = id ? latestOfMatch.get(id) : undefined;
    if (
      id &&
      (best === undefined || it.c.modified_ms > items[best].c.modified_ms)
    )
      latestOfMatch.set(id, k);
  });
  const matchBucket = new Map(
    [...latestOfMatch].map(([id, k]) => [id, bucketOf(k)]),
  );
  const groups: Group[] = [];
  const knownMatches = new Map<string, Group>();
  // Your edits and exports go with the clip they were made from, in its
  // match, not loose on the day they were exported.
  const byStem = new Map(
    items.map((it) => [it.c.name.replace(/\.[^.]+$/, ""), it]),
  );
  const sourceOf = (c: ClipInfo) => {
    const stem = editSourceStem(c.name);
    return stem ? byStem.get(stem) : undefined;
  };
  const groupOf = new Map<string, Group>();
  const placed: Items = [];
  let lastAt = 0;
  items.forEach((it, k) => {
    if (sourceOf(it.c)) {
      placed.push(it);
      return;
    }
    const match = matchOf(it.c);
    const identity = matchIdentity(it.c);
    const bucket = (identity && matchBucket.get(identity)) || bucketOf(k);
    const game = gameOf(it.c);
    const matchKey = identity ? `${bucket.key}:${identity}` : null;
    const existing = matchKey ? knownMatches.get(matchKey) : undefined;
    if (existing) {
      existing.items.push(it);
      groupOf.set(it.c.path, existing);
      // Do not join an unknown recording across an intervening known match.
      lastAt = 0;
      return;
    }
    let g: Group | undefined = groups[groups.length - 1];
    const prevMatch = g ? matchOf(g.items[0].c) : null;
    const family = familyOf(it.c);
    const prevFamily = g ? familyOf(g.items[0].c) : null;
    const sameRun =
      !!g &&
      g.date === bucket.key &&
      g.runGame === game &&
      (match || prevMatch
        ? match?.id === prevMatch?.id
        : family || prevFamily
          ? family === prevFamily
          : Math.abs(lastAt - it.c.modified_ms) <= RUN_GAP_MS);
    if (!sameRun) {
      g = {
        key: `${bucket.key}:${groups.length}`,
        date: bucket.key,
        recent: bucket.recent,
        label: bucket.label,
        meta: "",
        dayItems: [],
        runKey: "",
        runRecent: false,
        runGame: game,
        runLabel: "",
        runMeta: "",
        items: [],
      };
      groups.push(g);
      if (matchKey) knownMatches.set(matchKey, g);
    }
    g!.items.push(it);
    groupOf.set(it.c.path, g!);
    lastAt = it.c.modified_ms;
  });
  let pending = placed;
  while (pending.length) {
    const remaining: Items = [];
    for (const it of pending) {
      const home = groupOf.get(sourceOf(it.c)!.c.path);
      if (home) {
        home.items.push(it);
        groupOf.set(it.c.path, home);
      } else remaining.push(it);
    }
    if (remaining.length === pending.length) break;
    pending = remaining;
  }
  const summary = (list: Items) => {
    const names = [...new Set(list.map(({ c }) => gameName(gameOf(c))))];
    const gamesText =
      names.length > 3
        ? `${names.slice(0, 3).join(", ")} +${names.length - 3}`
        : names.join(", ");
    const recordings = list.filter(({ c }) => isRecording(c)).length;
    const size = formatSize(list.reduce((a, { c }) => a + c.size_bytes, 0));
    const matches = new Set(
      list.map(({ c }) => matchOf(c)?.id ?? "").filter(Boolean),
    ).size;
    const matchesText = matches > 1 ? ` · ${matches} matches` : "";
    return `${gamesText}${matchesText} · ${runContentsLabel(recordings, list.length - recordings)} · ${size}`;
  };
  const clock = (ms: number) =>
    formatDate(ms, { hour: "numeric", minute: "2-digit" });
  for (const g of groups) {
    const times = g.items.map(({ c }) => c.modified_ms);
    const first = Math.min(...times);
    const last = Math.max(...times);
    const oldest = g.items.find(({ c }) => c.modified_ms === first)!.c;
    const match = matchOf(g.items[0].c);
    // Days and sessions already say which day; coarser buckets don't.
    const day =
      g.date.startsWith("d:") || g.date.startsWith("s:")
        ? ""
        : `${formatDate(first, { month: "short", day: "numeric" })}, `;
    const span =
      first === last ? clock(first) : `${clock(first)} – ${clock(last)}`;
    g.runKey = libraryRunKey(
      g.runGame,
      match?.id ?? familyOf(oldest),
      oldest.path,
    );
    // Match rows start compact, including recordings saved just now.
    g.runRecent = false;
    g.runLabel = `${gameName(g.runGame)} · ${match ? matchLabel(match) : `${day}${span}`}`;
    const killsOf = (list: Items) =>
      list.reduce(
        (a, { c }) => a + clipKillCount(c.name, markerCounts[c.path] ?? 0),
        0,
      );
    const full = g.items.filter(({ c }) => isRecording(c));
    const fullSet = new Set(full);
    const kills = full.length
      ? Math.max(
          killsOf(full),
          killsOf(g.items.filter((it) => !fullSet.has(it))),
        )
      : killsOf(g.items);
    const size = formatSize(g.items.reduce((a, { c }) => a + c.size_bytes, 0));
    const edits = g.items.filter(({ c }) => isEdit(c.name)).length;
    g.runMeta = `${runContentsLabel(full.length, g.items.length - full.length - edits, edits)}${kills ? ` · ${kills} kills` : ""} · ${size}`;
    const player = match?.player_stats;
    if (
      player?.champion &&
      player.kills != null &&
      player.deaths != null &&
      player.assists != null
    ) {
      g.runMeta = `${runContentsLabel(full.length, g.items.length - full.length - edits, edits)} · ${player.champion} · ${player.kills}/${player.deaths}/${player.assists} · ${size}`;
    }
    g.items = placeEditsAfterSources(orderRunItems(g.items, isRecording));
  }
  const buckets = new Map<string, Group[]>();
  for (const g of groups) {
    const bucket = buckets.get(g.date) ?? [];
    bucket.push(g);
    buckets.set(g.date, bucket);
  }
  for (const bucket of buckets.values()) {
    bucket[0].dayItems = bucket.flatMap((g) => g.items);
    bucket[0].meta = summary(bucket[0].dayItems);
    for (const g of bucket.slice(1)) g.label = "";
  }
  return groups;
}
