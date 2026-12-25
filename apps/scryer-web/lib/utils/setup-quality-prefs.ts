import {
  buildQualityProfileTemplate,
  qualityProfileCatalogEntryFromDraft,
} from "@/lib/utils/quality-profiles";
import type {
  FacetQualityPrefs,
  ParsedQualityProfileEntry,
  QualityProfileSettingsPayload,
  QualityTargetId,
  ViewCategoryId,
} from "@/lib/types/quality-profiles";

const TARGET_TIERS: Record<QualityTargetId, string[]> = {
  "8k": ["4320P", "2160P", "1080P", "720P"],
  "4k": ["2160P", "1080P", "720P"],
  "1080p": ["1080P", "720P"],
};

export function setupQualityProfileId(facet: ViewCategoryId): string {
  return `wizard-${facet}`;
}

/** What the wizard's quality step shows for the selections the server has. */
export function setupFacetPrefsFromSettings(
  settings: QualityProfileSettingsPayload,
): Record<ViewCategoryId, FacetQualityPrefs> {
  const prefsFor = (scope: ViewCategoryId): FacetQualityPrefs => {
    const profileId =
      settings.categorySelections.find((entry) => entry.scope === scope)
        ?.effectiveProfileId ?? settings.globalProfileId;
    const tiers =
      settings.profiles
        .find((profile) => profile.id.toLowerCase() === profileId.toLowerCase())
        ?.criteria.qualityTiers.map((tier) => tier.trim().toUpperCase()) ?? [];
    return {
      quality: tiers.includes("4320P")
        ? "8k"
        : tiers.includes("2160P")
          ? "4k"
          : "1080p",
      persona:
        settings.categoryPersonaSelections.find(
          (entry) => entry.scope === scope,
        )?.effectivePersona ?? settings.globalScoringPersona,
    };
  };
  return {
    MOVIE: prefsFor("MOVIE"),
    SERIES: prefsFor("SERIES"),
    ANIME: prefsFor("ANIME"),
  };
}

/**
 * The profile the wizard saves for one media type. An earlier wizard run
 * removed the built-in profiles, so neither they nor an older wizard profile
 * can be counted on to be there.
 */
export function buildSetupQualityProfile(
  existing: ParsedQualityProfileEntry[],
  facet: ViewCategoryId,
  target: QualityTargetId,
  name: string,
): ParsedQualityProfileEntry {
  const id = setupQualityProfileId(facet);
  const byId = (wanted: string) =>
    existing.find((entry) => entry.id.toLowerCase() === wanted.toLowerCase());
  const builtin = byId(target);
  if (builtin) {
    return { id, name, criteria: { ...builtin.criteria } };
  }
  const tiers = TARGET_TIERS[target];
  const base =
    byId(id)?.criteria ??
    qualityProfileCatalogEntryFromDraft({
      ...buildQualityProfileTemplate(id, name),
      // The built-in profiles do not take whole discs either.
      allow_bd_disk: false,
    }).criteria;
  return {
    id,
    name,
    criteria: {
      ...base,
      quality_tiers: [...tiers],
      archival_quality: tiers[0],
      cutoff_tier:
        base.cutoff_tier && tiers.includes(base.cutoff_tier)
          ? base.cutoff_tier
          : null,
    },
  };
}
