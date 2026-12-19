import assert from "node:assert/strict";
import test from "node:test";

import {
  buildHomeModel,
  formatRemaining,
  summarySentence,
  type HomeQueueItem,
} from "./home-model.ts";

function item(over: Partial<HomeQueueItem>): HomeQueueItem {
  return {
    id: over.id ?? "q",
    titleId: null,
    titleName: "Sample",
    facet: "MOVIE",
    displayState: "DOWNLOADING",
    progressPercent: 10,
    remainingSeconds: null,
    sizeBytes: null,
    attentionRequired: false,
    attentionReason: null,
    importStatus: null,
    importErrorMessage: null,
    clientName: "client",
    queuedAt: null,
    ...over,
  };
}

const now = new Date("2026-12-19T12:00:00Z");

test("home splits the queue into problems and downloads, and the sentence counts the same lists", () => {
  const model = buildHomeModel({
    now,
    queue: [
      item({ id: "a", displayState: "IMPORT_FAILED", importErrorMessage: "only a sample" }),
      item({ id: "b", attentionRequired: true, attentionReason: "no peers" }),
      item({ id: "c", displayState: "DOWNLOADING", remainingSeconds: 1200 }),
      item({ id: "d", displayState: "IMPORTING", remainingSeconds: 60 }),
      item({ id: "e", displayState: "COMPLETED" }),
    ],
    imports: [
      { id: "i1", titleId: "t", titleName: "x", posterUrl: null, facet: "MOVIE", quality: null, occurredAt: "2026-12-19T02:00:00Z", episode: null },
      { id: "i2", titleId: "t", titleName: "y", posterUrl: null, facet: "MOVIE", quality: null, occurredAt: "2026-12-10T02:00:00Z", episode: null },
    ],
    roots: [
      { path: "/tv", libraryName: "TV", usedBytes: 87, totalBytes: 100 },
      { path: "/movies", libraryName: "Movies", usedBytes: 50, totalBytes: 100 },
    ],
  });

  assert.deepEqual(model.problems.map((p) => [p.item.id, p.kind, p.detail]), [
    ["a", "import", "only a sample"],
    ["b", "stuck", "no peers"],
  ]);
  assert.deepEqual(model.downloads.map((d) => d.item.id), ["d", "c"]);
  assert.equal(model.arrivedRecentCount, 1);
  assert.deepEqual(model.fullRoots.map((r) => r.path), ["/tv"]);

  const sentence = summarySentence(model).map((p) => p.text).join("");
  assert.equal(sentence, "In the last day 1 thing arrived. 2 need you, 2 are downloading.");
});

test("an empty day says so", () => {
  const model = buildHomeModel({ now, queue: [], imports: [], roots: [] });
  assert.equal(
    summarySentence(model).map((p) => p.text).join(""),
    "Nothing new arrived today. All caught up.",
  );
});

test("remaining time reads in plain words", () => {
  assert.equal(formatRemaining(null), null);
  assert.equal(formatRemaining(30), "about a minute");
  assert.equal(formatRemaining(1200), "about 20 min");
  assert.equal(formatRemaining(7200), "about 2 h");
});
