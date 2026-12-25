import assert from "node:assert/strict";
import test from "node:test";
import { loadLocaleDictionary, t } from "../i18n/index.ts";
import { blockCodeLabel } from "./block-code-label.ts";

test("a refusal code reads as words, known or not", async () => {
  await loadLocaleDictionary("eng");
  const english = (key: string) => t(key, "eng");
  assert.equal(
    blockCodeLabel("quality_not_in_profile_tiers", english),
    "Quality is not in the profile",
  );
  assert.equal(blockCodeLabel("my_own_rule", english), "my own rule");
});
