import type { MetadataTvdbSearchItem } from "@/lib/graphql/smg-queries";

/** Sentinel used by callers when the dialog is closed so they don't need to pass null. */
export const EMPTY_SEARCH_RESULT: MetadataTvdbSearchItem = {
  tvdbId: "",
  name: "",
  imdbId: null,
  slug: null,
  type: null,
  year: null,
  status: null,
  overview: null,
  popularity: null,
  posterUrl: null,
  language: null,
  runtimeMinutes: null,
  sortTitle: null,
};
