import assert from "node:assert/strict";
import test from "node:test";

import type { RuntimeTuningEntry } from "@/lib/types/settings";
import en from "../i18n/locales/en.ts";
import {
  durationHint,
  groupRuntimeTuning,
  isRuntimeTuningDraftValid,
  RUNTIME_TUNING_GROUPS,
  RUNTIME_TUNING_KEY_GROUPS,
  RUNTIME_TUNING_UNITS,
  runtimeTuningChanges,
  runtimeTuningDraft,
  runtimeTuningText,
  runtimeTuningUnitKey,
} from "./runtime-tuning.ts";

function entry(overrides: Partial<RuntimeTuningEntry> = {}) {
  return {
    key: "rss_interval_seconds",
    environmentVariable: "SCRYER_RSS_TARGET_INTERVAL_SECS",
    kind: "NUMBER",
    editable: true,
    source: "DEFAULT",
    runningValue: 900,
    savedValue: null,
    defaultValue: 900,
    minimum: 600,
    maximum: 86_400,
    ...overrides,
  } satisfies RuntimeTuningEntry;
}

test("every assembled text key exists in English", () => {
  const keys = [
    ...RUNTIME_TUNING_GROUPS.map((group) => group.labelKey),
    ...RUNTIME_TUNING_UNITS.map((unit) => unit.labelKey),
    ...Object.keys(RUNTIME_TUNING_KEY_GROUPS).flatMap((key) =>
      Object.values(runtimeTuningText(key)!),
    ),
  ];
  assert.deepEqual(
    keys.filter((key) => !en[key]),
    [],
  );
});

test("entries are grouped, and unknown keys still show with a unit", () => {
  const groups = groupRuntimeTuning([
    entry({ key: "metrics" }),
    entry({ key: "constructor" }),
    entry({ key: "new_thing_days" }),
    entry(),
  ]);
  assert.deepEqual(
    groups.map((group) => [group.id, group.entries.map(({ key }) => key)]),
    [
      ["schedules", ["rss_interval_seconds"]],
      ["other", ["constructor", "new_thing_days"]],
      ["deployment", ["metrics"]],
    ],
  );
  assert.equal(runtimeTuningText("constructor"), null);
  assert.equal(
    runtimeTuningUnitKey("new_thing_days"),
    "settings.k3s.unit.days",
  );
});

test("a save sends only what changes, and null for an emptied field", () => {
  const key = "rss_interval_seconds";
  const saved = entry({ savedValue: 1200 });
  assert.deepEqual(runtimeTuningChanges([saved], {}), []);
  assert.deepEqual(runtimeTuningChanges([saved], { [key]: "1200" }), []);
  assert.deepEqual(runtimeTuningChanges([saved], { [key]: "1800" }), [
    { key, value: 1800 },
  ]);
  assert.deepEqual(runtimeTuningChanges([saved], { [key]: "" }), [
    { key, value: null },
  ]);
  // Nothing is saved, so neither an empty field nor the default is a change.
  assert.deepEqual(runtimeTuningChanges([entry()], { [key]: "" }), []);
  assert.deepEqual(runtimeTuningChanges([entry()], { [key]: "900" }), []);
});

test("a locked entry is never sent", () => {
  const drafts = { rss_interval_seconds: "1800" };
  for (const locked of [
    entry({ editable: false }),
    entry({ source: "ENVIRONMENT" }),
  ]) {
    assert.deepEqual(runtimeTuningChanges([locked], drafts), []);
  }
});

test("a field shows the edit, else the saved value, not the running one", () => {
  const saved = entry({ savedValue: 1200, runningValue: 900 });
  assert.equal(runtimeTuningDraft(saved, {}), "1200");
  assert.equal(runtimeTuningDraft(saved, { rss_interval_seconds: "" }), "");
  assert.equal(runtimeTuningDraft(entry(), {}), "");
});

test("the server's range is inclusive and an empty field is allowed", () => {
  for (const draft of ["", "600", "86400"]) {
    assert.equal(isRuntimeTuningDraftValid(entry(), draft), true, draft);
  }
  for (const draft of ["599", "86401", "-1", "7e2", "9".repeat(400)]) {
    assert.equal(isRuntimeTuningDraftValid(entry(), draft), false, draft);
  }
});

test("seconds read as a duration from a minute up", () => {
  // Abbreviations come from the runtime's locale data, so only the amounts and
  // the parts are fixed here.
  const amounts = (seconds: number) =>
    durationHint(seconds, "eng")?.match(/\d+/g) ?? null;
  assert.equal(durationHint(59, "eng"), null);
  assert.match(durationHint(900, "eng")!, /^15\smin/);
  assert.deepEqual(amounts(5_400), ["1", "30"]);
  assert.deepEqual(amounts(604_800), ["7"]);
  assert.deepEqual(amounts(90_061), ["1", "1", "1", "1"]);
});
