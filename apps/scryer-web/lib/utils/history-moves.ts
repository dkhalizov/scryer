type MoveHistoryEvent = {
  eventType: string;
  // Null for a title-less history event; a move always has a title, so this
  // only widens the structural type to match TitleHistoryEvent.
  titleId: string | null;
  sourcePath?: string | null;
  destPath?: string | null;
  dataJson?: unknown;
};

/** Human-readable details for a completed title relocation. */
export function titleMoveHistoryDetails(event: MoveHistoryEvent) {
  if (event.eventType !== "title_moved") return null;
  const data =
    event.dataJson && typeof event.dataJson === "object"
      ? (event.dataJson as Record<string, unknown>)
      : {};
  const text = (key: string) =>
    typeof data[key] === "string" ? (data[key] as string) : "";
  const methods: Record<string, string> = {
    move_with_scryer: "Scryer moved the files",
    user_moved_files: "Files moved manually; catalog updated",
    catalog_only: "Catalog updated",
    files_already_there: "Existing files validated; catalog updated",
  };
  const entries = [
    {
      key: "operation",
      value:
        text("source_library_id") !== text("destination_library_id")
          ? "Library transfer"
          : "Root move",
    },
    {
      key: "status",
      value: data.completed_with_warnings
        ? "Completed with warnings"
        : "Completed",
    },
    { key: "method", value: methods[text("mode")] ?? "" },
    { key: "source_library", value: text("source_library_name") },
    { key: "destination_library", value: text("destination_library_name") },
    { key: "source_path", value: event.sourcePath || text("source_path") },
    { key: "dest_path", value: event.destPath || text("destination_path") },
    {
      key: "merged_from",
      value:
        text("source_title_id") && text("source_title_id") !== event.titleId
          ? text("source_title_name")
          : "",
    },
    { key: "notes", value: text("detail") },
  ];
  return entries.filter((entry) => entry.value);
}

/** The old and new path of each file a rename moved; the server lists them in pairs. */
export function fileRenameHistoryDetails(event: MoveHistoryEvent) {
  if (event.eventType !== "file_renamed") return null;
  const payload = event.dataJson as
    { data?: { media_updates?: unknown } } | null | undefined;
  const updates = payload?.data?.media_updates;
  if (!Array.isArray(updates)) return null;
  const entries = updates.flatMap((update: unknown) => {
    const { path, update_type: type } = (update ?? {}) as Record<
      string,
      unknown
    >;
    if (typeof path !== "string" || !path) return [];
    return [
      { key: type === "deleted" ? "source_path" : "dest_path", value: path },
    ];
  });
  return entries.length > 0 ? entries : null;
}
