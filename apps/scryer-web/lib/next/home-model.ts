// Home for the redesigned UI (P92): turns the raw lists the page loads into the
// sections it shows and the one summary sentence above them. Counts come from
// the same lists the sections render, so the sentence never disagrees with them.

export type HomeQueueItem = {
  id: string;
  titleId: string | null;
  titleName: string;
  facet: string | null;
  displayState: string;
  progressPercent: number;
  remainingSeconds: number | null;
  sizeBytes: number | null;
  attentionRequired: boolean;
  attentionReason: string | null;
  importStatus: string | null;
  importErrorMessage: string | null;
  clientName: string;
  queuedAt: string | null;
};

export type HomeImport = {
  id: string;
  titleId: string;
  titleName: string;
  posterUrl: string | null;
  facet: string;
  quality: string | null;
  occurredAt: string;
  episode: { seasonNumber: number | null; episodeNumber: number | null } | null;
};

export type HomeStorageRoot = {
  path: string;
  libraryName: string | null;
  usedBytes: number;
  totalBytes: number;
};

export type ProblemKind = "stuck" | "import" | "failed";

export type HomeProblem = {
  item: HomeQueueItem;
  kind: ProblemKind;
  label: string;
  detail: string;
};

export type HomeDownload = {
  item: HomeQueueItem;
  label: string;
};

export type HomeModel = {
  problems: HomeProblem[];
  downloads: HomeDownload[];
  arrived: HomeImport[];
  arrivedRecentCount: number;
  fullRoots: HomeStorageRoot[];
};

const FAILED_IMPORT = new Set(["IMPORT_FAILED", "IMPORT_BLOCKED"]);
const ACTIVE = new Map([
  ["QUEUED", "Waiting to start"],
  ["DOWNLOADING", "Downloading"],
  ["POST_PROCESSING", "Finishing up"],
  ["IMPORT_PENDING", "Ready to import"],
  ["IMPORTING", "Importing"],
]);

export const FULL_ROOT_RATIO = 0.85;
const RECENT_MS = 24 * 60 * 60 * 1000;

function problemFor(item: HomeQueueItem): HomeProblem | null {
  const reason = item.attentionReason?.trim() || null;
  if (FAILED_IMPORT.has(item.displayState) || item.importStatus === "FAILED") {
    return {
      item,
      kind: "import",
      label: "Couldn't import",
      detail:
        item.importErrorMessage?.trim() ||
        reason ||
        "The download finished but could not be added to the library.",
    };
  }
  if (item.displayState === "FAILED") {
    return {
      item,
      kind: "failed",
      label: "Download failed",
      detail: reason || "The download client reported a failure.",
    };
  }
  if (item.attentionRequired || item.displayState === "WARNING") {
    return {
      item,
      kind: "stuck",
      label: "Stuck",
      detail: reason || "The download is not moving.",
    };
  }
  return null;
}

export function buildHomeModel(input: {
  queue: HomeQueueItem[];
  imports: HomeImport[];
  roots: HomeStorageRoot[];
  now: Date;
}): HomeModel {
  const problems: HomeProblem[] = [];
  const downloads: HomeDownload[] = [];
  for (const item of input.queue) {
    const problem = problemFor(item);
    if (problem) {
      problems.push(problem);
      continue;
    }
    const label = ACTIVE.get(item.displayState);
    if (label) downloads.push({ item, label });
  }
  downloads.sort(
    (a, b) =>
      (a.item.remainingSeconds ?? Number.MAX_SAFE_INTEGER) -
      (b.item.remainingSeconds ?? Number.MAX_SAFE_INTEGER),
  );

  const arrived = [...input.imports].sort(
    (a, b) => Date.parse(b.occurredAt) - Date.parse(a.occurredAt),
  );
  const cutoff = input.now.getTime() - RECENT_MS;
  const arrivedRecentCount = arrived.filter(
    (entry) => Date.parse(entry.occurredAt) >= cutoff,
  ).length;

  const fullRoots = input.roots.filter(
    (root) =>
      root.totalBytes > 0 && root.usedBytes / root.totalBytes >= FULL_ROOT_RATIO,
  );

  return { problems, downloads, arrived, arrivedRecentCount, fullRoots };
}

function plural(count: number, one: string, many: string) {
  return `${count} ${count === 1 ? one : many}`;
}

export type SummaryPart = { text: string; count?: number; tone?: "arrived" | "problem" | "active" };

/** The one sentence at the top of Home, split so the counts can be styled. */
export function summarySentence(model: HomeModel): SummaryPart[] {
  const parts: SummaryPart[] = [];
  const arrived = model.arrivedRecentCount;
  const problems = model.problems.length;
  const active = model.downloads.length;

  if (arrived > 0) {
    parts.push({ text: "In the last day " });
    parts.push({ text: plural(arrived, "thing", "things"), count: arrived, tone: "arrived" });
    parts.push({ text: " arrived." });
  } else {
    parts.push({ text: "Nothing new arrived today." });
  }

  if (problems === 0 && active === 0) {
    parts.push({ text: " All caught up." });
    return parts;
  }
  if (problems > 0) {
    parts.push({ text: " " });
    parts.push({ text: String(problems), count: problems, tone: "problem" });
    parts.push({ text: problems === 1 ? " needs you" : " need you" });
    parts.push({ text: active > 0 ? ", " : "." });
  } else {
    parts.push({ text: " " });
  }
  if (active > 0) {
    parts.push({ text: String(active), count: active, tone: "active" });
    parts.push({ text: active === 1 ? " is downloading." : " are downloading." });
  }
  return parts;
}

export function formatRemaining(seconds: number | null): string | null {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return null;
  if (seconds < 90) return "about a minute";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${minutes} min`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `about ${hours} h`;
  return `about ${Math.round(hours / 24)} days`;
}

export function formatBytes(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}
