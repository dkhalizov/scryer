type RenamePlanCounts = {
  renamable: number;
  noop: number;
  conflicts: number;
  errors: number;
};

/** What a rename plan holds, "2 files to rename · 1 name conflict", without the zero parts. */
export function renamePlanSummary(
  plan: RenamePlanCounts,
  t: (key: string, values?: Record<string, number>) => string,
): string {
  const parts = (
    [
      ["rename.summaryRenamable", plan.renamable],
      ["rename.summaryUnchanged", plan.noop],
      ["rename.summaryConflicts", plan.conflicts],
      ["rename.summaryErrors", plan.errors],
    ] as const
  )
    .filter(([, count]) => count > 0)
    .map(([key, count]) => t(key, { count }));
  return parts.join(" · ") || t("rename.noRenamableFiles");
}
