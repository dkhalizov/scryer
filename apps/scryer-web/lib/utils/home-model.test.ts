import assert from "node:assert/strict";
import test from "node:test";

import {
  buildHomeModel,
  readableRelease,
  calendarStateKey,
  episodeCode,
  episodeRanges,
  formatBytes,
  HOME_IMPORT_LIMIT,
  remainingParts,
  type HomeImport,
  type HomeQueueItem,
} from "./home-model.ts";

function item(over: Partial<HomeQueueItem>): HomeQueueItem {
  return {
    id: "q",
    titleId: null,
    titleName: "Sample",
    facet: "MOVIE",
    displayState: "DOWNLOADING",
    progressPercent: 10,
    remainingSeconds: null,
    attentionRequired: false,
    attentionReason: null,
    importStatus: null,
    importErrorMessage: null,
    clientId: "c",
    clientType: "qbittorrent",
    downloadClientItemId: "h",
    importActions: null,
    ...over,
  };
}

function imported(id: string, titleId: string, at: string, s?: number, e?: number): HomeImport {
  return {
    id,
    titleId,
    titleName: titleId,
    posterUrl: null,
    facet: "SERIES",
    occurredAt: at,
    episode: s == null ? null : { seasonNumber: s, episodeNumber: e! },
  };
}

const now = new Date("2026-12-19T12:00:00Z");

test("home splits the queue, adds searched-but-missing items, and folds arrivals per title", () => {
  const model = buildHomeModel({
    now,
    queue: [
      item({ id: "a", displayState: "IMPORT_FAILED", importErrorMessage: "only a sample" }),
      item({ id: "b", attentionRequired: true, attentionReason: "no peers" }),
      item({ id: "c", displayState: "DOWNLOADING", remainingSeconds: 1200 }),
      item({ id: "d", displayState: "IMPORTING", remainingSeconds: 60 }),
      item({ id: "e", displayState: "COMPLETED" }),
    ],
    wanted: [
      { id: "w1", titleId: "t", titleName: "Never searched", titleFacet: "SERIES", seasonNumber: 1, episodeNumber: 1, lastSearchAt: null },
      { id: "w2", titleId: "t", titleName: "Searched", titleFacet: "SERIES", seasonNumber: 2, episodeNumber: 7, lastSearchAt: "2026-12-19T10:00:00Z" },
    ],
    imports: [
      imported("i1", "x", "2026-12-19T02:00:00Z", 1, 2),
      imported("i2", "x", "2026-12-19T03:00:00Z", 1, 1),
      imported("i3", "y", "2026-12-10T02:00:00Z"),
    ],
    roots: [
      { path: "/tv", libraryName: "TV", usedBytes: 87, totalBytes: 100 },
      { path: "/movies", libraryName: "Movies", usedBytes: 50, totalBytes: 100 },
      { path: "/anime", libraryName: "Anime", usedBytes: 87, totalBytes: 100 },
      { path: "/gone", libraryName: "Old", usedBytes: null, totalBytes: null },
    ],
  });

  assert.deepEqual(model.problems.map((p) => [p.key, p.kind, p.detail]), [
    ["q-a", "import", "only a sample"],
    ["q-b", "stuck", "no peers"],
    ["w-t", "notFound", null],
  ]);
  assert.deepEqual(model.downloads.map((d) => [d.item.id, d.state]), [["d", "importing"], ["c", "downloading"]]);
  assert.equal(model.arrivedRecentCount, 2);
  assert.deepEqual(model.arrivals.map((a) => [a.titleId, episodeRanges(a.episodes)]), [["x", "S01E01–02"]]);
  assert.deepEqual(model.earlierArrivals.map((a) => a.titleId), ["y"]);
  assert.deepEqual(model.fullRoots.map((disk) => disk.names), [["TV", "Anime"]]);
  assert.deepEqual(model.unreachableRoots, ["/gone"]);
  assert.match(formatBytes(15_000_000_000, "ru"), /^15\sГБ$/);
});

test("episode ranges collapse runs and keep gaps", () => {
  assert.equal(
    episodeRanges([
      { seasonNumber: 1, episodeNumber: 1 },
      { seasonNumber: 1, episodeNumber: 2 },
      { seasonNumber: 1, episodeNumber: 4 },
      { seasonNumber: 2, episodeNumber: 1 },
    ]),
    "S01E01–02, S01E04, S02E01",
  );
});

test("remaining time picks a readable unit", () => {
  assert.equal(remainingParts(null), null);
  assert.deepEqual(remainingParts(30), { unit: "minute", count: 1 });
  assert.deepEqual(remainingParts(1200), { unit: "minutes", count: 20 });
  assert.deepEqual(remainingParts(7200), { unit: "hours", count: 2 });
});

test("raw release names read as a title", () => {
  assert.equal(readableRelease("Some.Show.S06E08.720p.HDTV.x264-GRP"), "Some Show S06E08");
  assert.equal(readableRelease("A.Film.2019.1080p.BluRay-GRP"), "A Film");
  assert.equal(readableRelease("Already Readable"), "Already Readable");
});

test("the problem count includes the not-found titles that are not listed", () => {
  const wanted = Array.from({ length: 5 }, (_, i) => ({
    id: `w${i}`,
    titleId: `t${i}`,
    titleName: `Sample ${i}`,
    titleFacet: "MOVIE",
    seasonNumber: null,
    episodeNumber: null,
    lastSearchAt: "2026-12-19T01:00:00Z",
  }));
  const imports = Array.from({ length: HOME_IMPORT_LIMIT }, (_, i) => imported(`i${i}`, `t${i}`, "2026-12-19T03:00:00Z"));
  const model = buildHomeModel({ now: new Date("2026-12-19T04:00:00Z"), queue: [], wanted, imports, roots: [] });
  assert.equal(model.problems.length, 3);
  assert.equal(model.problemCount, 5);
  assert.equal(model.arrivedRecentCapped, true);
});

test("only an episode has an episode code", () => {
  assert.equal(episodeCode({ seasonNumber: 2, episodeNumber: 5 }), "S02E05");
  assert.equal(episodeCode({ seasonNumber: 0, episodeNumber: 1 }), "S00E01");
  assert.equal(episodeCode({ seasonNumber: null, episodeNumber: null }), null);
});

test("a calendar row says what is known about its file", () => {
  const row = (state: string | null, airDate = "2026-12-18", monitored = true) =>
    calendarStateKey({ monitored, airDate, mediaAvailability: state ? { state } : null }, "2026-12-19");
  assert.equal(row("AVAILABLE"), "calendarList.arrived");
  assert.equal(row("PENDING_SCAN"), "calendarList.arrived");
  assert.equal(row("SCAN_FAILED"), "calendarList.needsLook");
  assert.equal(row("REVIEW_REQUIRED"), "calendarList.needsLook");
  assert.equal(row(null, "2026-12-18", false), "calendarList.notWatching");
  assert.equal(row("MISSING"), "calendarList.notFound");
  assert.equal(row("MISSING", "2026-12-19"), "calendarList.coming");
});
