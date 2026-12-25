// Home (P93): turns the lists the page loads into the sections it shows.

export type HomeQueueItem = {
  id: string;
  titleId: string | null;
  titleName: string;
  facet: string | null;
  displayState: string;
  progressPercent: number;
  remainingSeconds: number | null;
  attentionRequired: boolean;
  attentionReason: string | null;
  importStatus: string | null;
  importErrorMessage: string | null;
  clientId: string;
  clientType: string;
  downloadClientItemId: string | null;
  importActions: { markFailed: boolean } | null;
};

export type HomeImport = {
  id: string;
  titleId: string;
  titleName: string;
  posterUrl: string | null;
  facet: string;
  occurredAt: string;
  episode: { seasonNumber: number | null; episodeNumber: number | null } | null;
};

/** Recent imports folded per title, so a season import is one poster. */
export type HomeArrival = {
  titleId: string;
  titleName: string;
  posterUrl: string | null;
  facet: string;
  latestAt: string;
  episodes: { seasonNumber: number; episodeNumber: number }[];
};

export type HomeWantedItem = {
  id: string;
  titleId: string;
  titleName: string;
  titleFacet: string | null;
  titleSlug?: string | null;
  librarySlug?: string | null;
  seasonNumber: number | null;
  episodeNumber: number | null;
  lastSearchAt: string | null;
  status?: string;
};

export type HomeStorageRoot = {
  path: string;
  libraryName: string | null;
  usedBytes: number | null;
  totalBytes: number | null;
};

/** One nearly full disk, with every library that is on it. */
export type HomeFullDisk = {
  key: string;
  names: string[];
  usedBytes: number;
  totalBytes: number;
};

export type ProblemKind = "stuck" | "import" | "failed" | "notFound";

export type HomeProblem =
  | { kind: "stuck" | "import" | "failed"; key: string; titleName: string; facet: string | null; detail: string | null; item: HomeQueueItem }
  | { kind: "notFound"; key: string; titleName: string; facet: string | null; detail: null; wanted: HomeWantedItem[] };

export type HomeDownload = { item: HomeQueueItem; state: "waiting" | "downloading" | "finishing" | "importing" };

export type HomeModel = {
  problems: HomeProblem[];
  /** All problems, with the not-found titles `problems` leaves out. */
  problemCount: number;
  downloads: HomeDownload[];
  /** Arrivals of the last 24 hours. */
  arrivals: HomeArrival[];
  earlierArrivals: HomeArrival[];
  arrivedRecentCount: number;
  /** Every fetched import is recent, so there may be more than the count. */
  arrivedRecentCapped: boolean;
  fullRoots: HomeFullDisk[];
  /** Paths the server could not measure: gone, or not mounted. */
  unreachableRoots: string[];
};

const FAILED_IMPORT = new Set(["IMPORT_FAILED", "IMPORT_BLOCKED"]);
const ACTIVE: Record<string, HomeDownload["state"]> = {
  QUEUED: "waiting",
  DOWNLOADING: "downloading",
  POST_PROCESSING: "finishing",
  IMPORT_PENDING: "importing",
  IMPORTING: "importing",
};

export const FULL_ROOT_RATIO = 0.85;
/** How many not-found items Home lists; the rest live in Library ▸ Missing. */
export const NOT_FOUND_LIMIT = 3;
/** How many recent imports Home asks for. */
export const HOME_IMPORT_LIMIT = 24;
const RECENT_MS = 24 * 60 * 60 * 1000;

function queueProblem(item: HomeQueueItem): HomeProblem | null {
  const reason = item.attentionReason?.trim() || null;
  const base = { key: `q-${item.id}`, titleName: item.titleName, facet: item.facet, item };
  if (FAILED_IMPORT.has(item.displayState) || item.importStatus === "FAILED") {
    return { ...base, kind: "import", detail: item.importErrorMessage?.trim() || reason };
  }
  if (item.displayState === "FAILED") return { ...base, kind: "failed", detail: reason };
  if (item.attentionRequired || item.displayState === "WARNING") return { ...base, kind: "stuck", detail: reason };
  return null;
}

export function foldArrivals(imports: HomeImport[]): HomeArrival[] {
  const byTitle = new Map<string, HomeArrival>();
  const sorted = [...imports].sort((a, b) => Date.parse(b.occurredAt) - Date.parse(a.occurredAt));
  for (const entry of sorted) {
    let arrival = byTitle.get(entry.titleId);
    if (!arrival) {
      arrival = {
        titleId: entry.titleId,
        titleName: entry.titleName,
        posterUrl: entry.posterUrl,
        facet: entry.facet,
        latestAt: entry.occurredAt,
        episodes: [],
      };
      byTitle.set(entry.titleId, arrival);
    }
    const s = entry.episode?.seasonNumber;
    const e = entry.episode?.episodeNumber;
    if (s != null && e != null) arrival.episodes.push({ seasonNumber: s, episodeNumber: e });
  }
  for (const arrival of byTitle.values()) {
    arrival.episodes.sort((a, b) => Number(a.seasonNumber) - Number(b.seasonNumber) || Number(a.episodeNumber) - Number(b.episodeNumber));
  }
  return [...byTitle.values()];
}

export function buildHomeModel(input: {
  queue: HomeQueueItem[];
  imports: HomeImport[];
  wanted: HomeWantedItem[];
  roots: HomeStorageRoot[];
  now: Date;
}): HomeModel {
  const problems: HomeProblem[] = [];
  const downloads: HomeDownload[] = [];
  for (const item of input.queue) {
    const problem = queueProblem(item);
    if (problem) {
      problems.push(problem);
      continue;
    }
    const state = ACTIVE[item.displayState];
    if (state) downloads.push({ item, state });
  }
  downloads.sort(
    (a, b) =>
      (a.item.remainingSeconds ?? Number.MAX_SAFE_INTEGER) - (b.item.remainingSeconds ?? Number.MAX_SAFE_INTEGER),
  );

  // Only items Scryer already searched for: a missing item it has not tried yet
  // is not something the owner has to act on. One row per title.
  const byTitle = new Map<string, HomeWantedItem[]>();
  for (const item of input.wanted) {
    if (!item.lastSearchAt || item.status === "PAUSED") continue;
    const group = byTitle.get(item.titleId) ?? [];
    group.push(item);
    byTitle.set(item.titleId, group);
  }
  const lastSearch = (group: HomeWantedItem[]) => Math.max(...group.map((item) => Date.parse(item.lastSearchAt!)));
  const problemCount = problems.length + byTitle.size;
  const groups = [...byTitle.values()].sort((a, b) => lastSearch(b) - lastSearch(a)).slice(0, NOT_FOUND_LIMIT);
  for (const group of groups) {
    group.sort((a, b) => Number(a.seasonNumber ?? 0) - Number(b.seasonNumber ?? 0) || Number(a.episodeNumber ?? 0) - Number(b.episodeNumber ?? 0));
    problems.push({ kind: "notFound", key: `w-${group[0].titleId}`, titleName: group[0].titleName, facet: group[0].titleFacet, detail: null, wanted: group });
  }

  const cutoff = input.now.getTime() - RECENT_MS;
  const recent = input.imports.filter((entry) => Date.parse(entry.occurredAt) >= cutoff);
  const earlier = input.imports.filter((entry) => Date.parse(entry.occurredAt) < cutoff);

  // Roots with the same totals to the byte are on one disk.
  const disks = new Map<string, HomeFullDisk>();
  const unreachableRoots: string[] = [];
  for (const { path, libraryName, usedBytes, totalBytes } of input.roots) {
    if (usedBytes == null || totalBytes == null) {
      unreachableRoots.push(path);
      continue;
    }
    if (totalBytes <= 0 || usedBytes / totalBytes < FULL_ROOT_RATIO) continue;
    const key = `${usedBytes}/${totalBytes}`;
    const disk = disks.get(key) ?? { key, names: [], usedBytes, totalBytes };
    const name = libraryName ?? path;
    if (!disk.names.includes(name)) disk.names.push(name);
    disks.set(key, disk);
  }

  return {
    problems,
    problemCount,
    downloads,
    arrivals: foldArrivals(recent),
    earlierArrivals: foldArrivals(earlier),
    arrivedRecentCount: recent.length,
    arrivedRecentCapped: recent.length >= HOME_IMPORT_LIMIT,
    fullRoots: [...disks.values()],
    unreachableRoots,
  };
}

/** Bytes with the unit written in the given language ("15 ГБ" in Russian). */
export function formatBytes(bytes: number, language?: string): string {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte", "terabyte"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return new Intl.NumberFormat(language, {
    style: "unit",
    unit: units[unit],
    unitDisplay: "short",
    maximumFractionDigits: value >= 10 || unit === 0 ? 0 : 1,
  }).format(value);
}

/** Remaining time as a unit and count, for the caller to translate. */
export function remainingParts(seconds: number | null): { unit: "minute" | "minutes" | "hours" | "days"; count: number } | null {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return null;
  if (seconds < 90) return { unit: "minute", count: 1 };
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return { unit: "minutes", count: minutes };
  const hours = Math.round(minutes / 60);
  if (hours < 48) return { unit: "hours", count: hours };
  return { unit: "days", count: Math.round(hours / 24) };
}

const pad = (value: number) => String(value).padStart(2, "0");

/** "S02E05", or null for a movie. */
export function episodeCode(item: { seasonNumber: number | null; episodeNumber: number | null }): string | null {
  return item.seasonNumber == null || item.episodeNumber == null ? null : `S${pad(item.seasonNumber)}E${pad(item.episodeNumber)}`;
}

/** What a Calendar row says about its file; `today` is a local yyyy-mm-dd day. */
export function calendarStateKey(
  item: { monitored: boolean; airDate: string | null; mediaAvailability: { state: string } | null },
  today: string,
) {
  const state = item.mediaAvailability?.state;
  if (state === "AVAILABLE" || state === "PENDING_SCAN") return "calendarList.arrived";
  if (state === "SCAN_FAILED" || state === "REVIEW_REQUIRED") return "calendarList.needsLook";
  if (!item.monitored || state === "UNMONITORED") return "calendarList.notWatching";
  return (item.airDate ?? "").slice(0, 10) < today ? "calendarList.notFound" : "calendarList.coming";
}

/** "S02E05–08" style ranges for a folded arrival; at most `limit` groups. */
export function episodeRanges(input: { seasonNumber: number | string; episodeNumber: number | string }[]): string {
  const episodes = input.map((e) => ({ seasonNumber: Number(e.seasonNumber), episodeNumber: Number(e.episodeNumber) }));
  const groups: string[] = [];
  let i = 0;
  while (i < episodes.length) {
    const start = episodes[i];
    let end = start;
    while (
      i + 1 < episodes.length &&
      episodes[i + 1].seasonNumber === start.seasonNumber &&
      episodes[i + 1].episodeNumber === end.episodeNumber + 1
    ) {
      i += 1;
      end = episodes[i];
    }
    groups.push(
      end === start
        ? `S${pad(start.seasonNumber)}E${pad(start.episodeNumber)}`
        : `S${pad(start.seasonNumber)}E${pad(start.episodeNumber)}–${pad(end.episodeNumber)}`,
    );
    i += 1;
  }
  // ponytail: long gap-ridden runs read as a count instead of a list.
  return groups.length > 3 ? `${groups.slice(0, 2).join(", ")} +${episodes.length - 2}` : groups.join(", ");
}

/** "Show.Name.S06E08.720p.HDTV-GRP" → "Show Name S06E08" for downloads not yet tied to a title. */
export function readableRelease(name: string): string {
  if (/\s/.test(name)) return name;
  const words = name.split(/[._]/);
  const marker = words.findIndex((word) => /^(S\d+(E\d+)*|\d{4}|(19|20)\d\d|\d{3,4}p)$/i.test(word));
  const keep = marker < 0 ? words : words.slice(0, /^S\d+/i.test(words[marker]) ? marker + 1 : marker);
  return (
    keep.join(" ") || name
  );
}
