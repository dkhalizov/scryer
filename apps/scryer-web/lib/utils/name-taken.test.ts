import assert from "node:assert/strict";
import { test } from "node:test";
import { isNameTaken } from "./name-taken.ts";

test("a name is taken only when another record has it", () => {
  const records = [
    { id: "a", name: "Demo" },
    { id: "b", name: "demo" },
    { id: "c", name: "Other" },
  ];
  assert.equal(isNameTaken(records, " DEMO ", null), true);
  assert.equal(isNameTaken(records, "Demo", "c"), true);
  // An old duplicate can still be edited under its own name.
  assert.equal(isNameTaken(records, "Demo", "a"), false);
  assert.equal(isNameTaken(records, "New", null), false);
});
