import type { ResolvedTitleOverviewTarget } from "../title-overview-loader.ts";
import { buildOverviewDetailPath } from "./routing.ts";

// Some fields carry the enum (SERIES), others its string form (series).
export function facetView(facet: string | null | undefined) {
  const value = facet?.toUpperCase();
  if (value === "SERIES") return "series";
  if (value === "ANIME") return "anime";
  return "movies";
}

/**
 * Link props that open a title. A slug link carries the id, so the title page
 * skips the slug lookup; a title without a slug (or library slug) opens by id.
 */
export function overviewLink(title: {
  id: string;
  facet: string | null | undefined;
  slug?: string | null;
  librarySlug?: string | null;
}) {
  const { id, slug, librarySlug } = title;
  const view = facetView(title.facet);
  return slug && librarySlug
    ? {
        to: buildOverviewDetailPath(view, librarySlug, slug),
        state: { scryerOverviewTarget: { view, id, slug, librarySlug } },
      }
    : { to: `/${view}?id=${encodeURIComponent(id)}` };
}

/** Reuse a clicked title only when it belongs to the route now being shown. */
export function overviewTargetFromNavigation(
  state: unknown,
  route: { view: string; librarySlug: string | null; slug: string | null },
): ResolvedTitleOverviewTarget | null {
  if (!state || typeof state !== "object" || !("scryerOverviewTarget" in state))
    return null;
  const target = state.scryerOverviewTarget;
  if (!target || typeof target !== "object") return null;
  if (
    !("view" in target) ||
    target.view !== route.view ||
    !("slug" in target) ||
    target.slug !== route.slug ||
    !("librarySlug" in target) ||
    target.librarySlug !== route.librarySlug ||
    !route.slug ||
    !route.librarySlug ||
    !("id" in target) ||
    typeof target.id !== "string" ||
    !target.id.trim()
  )
    return null;
  return {
    id: target.id.trim(),
    slug: route.slug,
    librarySlug: route.librarySlug,
    libraryId:
      "libraryId" in target && typeof target.libraryId === "string"
        ? target.libraryId
        : null,
  };
}
