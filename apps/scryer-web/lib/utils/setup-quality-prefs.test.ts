import test from "node:test";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import type { QualityProfileSettingsPayload } from "../types/quality-profiles.ts";

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith("@/lib/")) {
      const path = specifier.slice("@/lib/".length);
      return nextResolve(
        new URL(`../${path}.ts`, import.meta.url).href,
        context,
      );
    }
    return nextResolve(specifier, context);
  },
});
const { buildSetupQualityProfile, setupFacetPrefsFromSettings } =
  await import("./setup-quality-prefs.ts");

test("the quality step shows the saved selections", () => {
  const prefs = setupFacetPrefsFromSettings({
    globalProfileId: "1080p",
    globalScoringPersona: "BALANCED",
    profiles: [
      { id: "1080p", name: "1080P", criteria: { qualityTiers: ["1080P"] } },
      {
        id: "custom",
        name: "4K preferred",
        criteria: { qualityTiers: ["2160p", "1080p"] },
      },
    ],
    categorySelections: [
      {
        scope: "SERIES",
        overrideProfileId: "custom",
        effectiveProfileId: "custom",
        inheritsGlobal: false,
      },
    ],
    categoryPersonaSelections: [
      {
        scope: "MOVIE",
        overridePersona: "AUDIOPHILE",
        effectivePersona: "AUDIOPHILE",
        inheritsGlobal: false,
      },
    ],
  } as unknown as QualityProfileSettingsPayload);
  assert.deepEqual(prefs, {
    MOVIE: { quality: "1080p", persona: "AUDIOPHILE" },
    SERIES: { quality: "4k", persona: "BALANCED" },
    ANIME: { quality: "1080p", persona: "BALANCED" },
  });
});

test("a profile is built when the built-in ones are gone", () => {
  const fresh = buildSetupQualityProfile([], "MOVIE", "4k", "Movies (4K)");
  assert.equal(fresh.id, "wizard-MOVIE");
  assert.deepEqual(fresh.criteria.quality_tiers, ["2160P", "1080P", "720P"]);
  assert.equal(fresh.criteria.allow_bd_disk, false);

  const older = {
    ...fresh,
    criteria: {
      ...fresh.criteria,
      cutoff_tier: "2160P",
      min_score_to_grab: 40,
    },
  };
  const next = buildSetupQualityProfile([older], "MOVIE", "1080p", "Movies");
  assert.deepEqual(next.criteria.quality_tiers, ["1080P", "720P"]);
  assert.equal(next.criteria.archival_quality, "1080P");
  assert.equal(next.criteria.cutoff_tier, null);
  assert.equal(next.criteria.min_score_to_grab, 40);
});
