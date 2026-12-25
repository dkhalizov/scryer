import assert from "node:assert/strict";
import test from "node:test";
import { formatRelativeTime, isWithinLastDay } from "./date-format.ts";

const now = new Date("2026-12-19T12:00:00Z");

test("relative time reads in both directions and in the UI language", () => {
  assert.equal(
    formatRelativeTime("2026-12-19T11:55:00Z", now, "en"),
    "5 minutes ago",
  );
  assert.equal(
    formatRelativeTime("2026-12-19T15:00:00Z", now, "en"),
    "in 3 hours",
  );
  assert.equal(
    formatRelativeTime("2026-12-17T12:00:00Z", now, "en"),
    "2 days ago",
  );
  assert.equal(
    formatRelativeTime("2026-12-19T12:00:20Z", now, "en"),
    "in 1 minute",
  );
  assert.equal(
    formatRelativeTime("2026-12-19T12:05:00Z", now, "ru"),
    "через 5 минут",
  );
  assert.equal(formatRelativeTime("not a date", now, "en"), "not a date");
});

test("a server started less than a day ago has less than a day of stats", () => {
  assert.equal(isWithinLastDay("2026-12-19T01:00:00Z", now), true);
  assert.equal(isWithinLastDay("2026-12-18T12:00:00Z", now), false);
  assert.equal(isWithinLastDay("", now), false);
});
