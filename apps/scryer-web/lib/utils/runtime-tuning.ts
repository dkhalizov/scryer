import type {
  RuntimeTuningEntry,
  RuntimeTuningEntryInput,
} from "@/lib/types/settings";

/** Order of the page's sections. "other" holds keys this build does not know. */
export const RUNTIME_TUNING_GROUPS = [
  { id: "schedules", labelKey: "settings.k3s.group.schedules" },
  { id: "transfers", labelKey: "settings.k3s.group.transfers" },
  { id: "limits", labelKey: "settings.k3s.group.limits" },
  { id: "history", labelKey: "settings.k3s.group.history" },
  { id: "other", labelKey: "settings.k3s.group.other" },
  { id: "deployment", labelKey: "settings.k3s.group.deployment" },
] as const;

export type RuntimeTuningGroupId = (typeof RUNTIME_TUNING_GROUPS)[number]["id"];

/** The section of every setting the server is known to offer. */
export const RUNTIME_TUNING_KEY_GROUPS: Readonly<
  Record<string, RuntimeTuningGroupId>
> = {
  list_sync_interval_seconds: "schedules",
  download_queue_poll_interval_seconds: "schedules",
  rss_interval_seconds: "schedules",
  background_library_refresh: "schedules",
  library_refresh_interval_seconds: "schedules",
  file_transfer_workers_per_volume: "transfers",
  import_fast_workers_per_client: "transfers",
  import_stall_timeout_seconds: "transfers",
  download_client_feedback_timeout_seconds: "transfers",
  rss_indexer_concurrency: "limits",
  rss_page_budget: "limits",
  indexer_plugin_memory_mib: "limits",
  release_decision_retention_days: "history",
  release_attempt_retention_days: "history",
  finished_workflow_retention_days: "history",
  failed_workflow_retention_days: "history",
  indexer_error_retention_days: "history",
  background_acquisition: "deployment",
  postgres_max_connections: "deployment",
  metrics: "deployment",
};

/**
 * Label and help of a known setting, or null for one this build does not know.
 * The keys are assembled here, so the unit test checks them against English.
 */
export function runtimeTuningText(
  key: string,
): { labelKey: string; helpKey: string } | null {
  return Object.hasOwn(RUNTIME_TUNING_KEY_GROUPS, key)
    ? {
        labelKey: `settings.k3s.${key}.label`,
        helpKey: `settings.k3s.${key}.help`,
      }
    : null;
}

/** Units by key suffix, so a setting this build does not know still has one. */
export const RUNTIME_TUNING_UNITS = [
  { suffix: "_seconds", labelKey: "settings.k3s.unit.seconds" },
  { suffix: "_days", labelKey: "settings.k3s.unit.days" },
  { suffix: "_mib", labelKey: "settings.k3s.unit.mib" },
] as const;

export function runtimeTuningUnitKey(key: string): string | null {
  return (
    RUNTIME_TUNING_UNITS.find((unit) => key.endsWith(unit.suffix))?.labelKey ??
    null
  );
}

/** The non-empty sections, each with its entries in the server's order. */
export function groupRuntimeTuning(entries: readonly RuntimeTuningEntry[]) {
  return RUNTIME_TUNING_GROUPS.map((group) => ({
    ...group,
    entries: entries.filter(
      (entry) =>
        (Object.hasOwn(RUNTIME_TUNING_KEY_GROUPS, entry.key)
          ? RUNTIME_TUNING_KEY_GROUPS[entry.key]
          : "other") === group.id,
    ),
  })).filter((group) => group.entries.length > 0);
}

/** The environment wins over a saved value, so such a row cannot be edited. */
export function isRuntimeTuningLocked(entry: RuntimeTuningEntry): boolean {
  return !entry.editable || entry.source === "ENVIRONMENT";
}

/**
 * Edited fields only, by key. An empty string means "no saved value", which
 * the server reads as the default.
 */
export type RuntimeTuningDrafts = Readonly<Record<string, string>>;

/** The text a field shows: the edit, else the saved value, else empty. */
export function runtimeTuningDraft(
  entry: RuntimeTuningEntry,
  drafts: RuntimeTuningDrafts,
): string {
  return Object.hasOwn(drafts, entry.key)
    ? drafts[entry.key]
    : String(entry.savedValue ?? "");
}

export function isRuntimeTuningDraftValid(
  entry: RuntimeTuningEntry,
  draft: string,
): boolean {
  if (draft === "") return true;
  if (!/^\d+$/.test(draft)) return false;
  const value = Number(draft);
  return value >= entry.minimum && value <= entry.maximum;
}

/**
 * What a save sends: only the entries whose saved value would change. Typing
 * the default into a field that has no saved value changes nothing.
 */
export function runtimeTuningChanges(
  entries: readonly RuntimeTuningEntry[],
  drafts: RuntimeTuningDrafts,
): RuntimeTuningEntryInput[] {
  return entries.flatMap((entry) => {
    if (isRuntimeTuningLocked(entry) || !Object.hasOwn(drafts, entry.key)) {
      return [];
    }
    const draft = drafts[entry.key];
    const value = draft === "" ? null : Number(draft);
    const unchanged =
      value === entry.savedValue ||
      (entry.savedValue === null && value === entry.defaultValue);
    return unchanged ? [] : [{ key: entry.key, value }];
  });
}

const DURATION_PARTS = [
  ["day", 86_400],
  ["hour", 3_600],
  ["minute", 60],
  ["second", 1],
] as const;

/** 900 as "15 min"; null below a minute, where seconds already read well. */
export function durationHint(
  seconds: number,
  locale: string | undefined,
): string | null {
  if (!Number.isSafeInteger(seconds) || seconds < 60) return null;
  let rest = seconds;
  const parts: string[] = [];
  for (const [unit, size] of DURATION_PARTS) {
    const count = Math.floor(rest / size);
    rest %= size;
    if (count > 0) {
      parts.push(
        new Intl.NumberFormat(locale, {
          style: "unit",
          unit,
          unitDisplay: "short",
        }).format(count),
      );
    }
  }
  return parts.join(" ");
}
