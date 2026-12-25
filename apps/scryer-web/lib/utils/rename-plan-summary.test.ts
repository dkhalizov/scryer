import assert from "node:assert/strict";
import test from "node:test";
import { renamePlanSummary } from "./rename-plan-summary.ts";

const t = (key: string, values?: Record<string, number>) =>
  values ? `${key}=${values.count}` : key;

test("a rename plan summary names only what the plan holds", () => {
  assert.equal(
    renamePlanSummary({ renamable: 1, noop: 0, conflicts: 5, errors: 0 }, t),
    "rename.summaryRenamable=1 · rename.summaryConflicts=5",
  );
  assert.equal(
    renamePlanSummary({ renamable: 0, noop: 0, conflicts: 0, errors: 0 }, t),
    "rename.noRenamableFiles",
  );
});
