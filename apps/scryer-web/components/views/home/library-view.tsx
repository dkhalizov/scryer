import { useMemo, useState } from "react";
import { Link, useSearchParams } from "react-router";
import { useQuery } from "urql";
import { libraryTitlesQuery } from "@/lib/graphql/queries";
import { buildOverviewDetailPath } from "@/lib/utils/routing";
import { useTranslate } from "@/lib/context/translate-context";
import { NextPoster, facetView } from "./poster";
import "./home.css";

type LibraryTitle = {
  id: string;
  name: string;
  facet: string;
  monitored: boolean;
  slug: string | null;
  year: number | null;
  posterUrl: string | null;
  librarySlug: string | null;
  episodesOwned: number | null;
  episodesTotal: number | null;
};

type TitlesResult = {
  titles: {
    items: LibraryTitle[];
    hasMore: boolean;
    totalCount: number;
    filterCounts: { all: number; missing: number; unmonitored: number } | null;
  };
};


// Titles without a slug (or library slug) open by id, as the other overview
// links do; buildOverviewDetailPath alone would land on the bare catalog.
function titleHref(title: { id: string; facet: string; slug: string | null; librarySlug: string | null }) {
  const view = facetView(title.facet);
  return title.slug && title.librarySlug
    ? buildOverviewDetailPath(view, title.librarySlug, title.slug)
    : `${buildOverviewDetailPath(view, null, null)}?id=${encodeURIComponent(title.id)}`;
}
const TYPES = [
  { id: null, label: "library.all" },
  { id: "MOVIE", label: "library.movies" },
  { id: "SERIES", label: "library.series" },
  { id: "ANIME", label: "library.anime" },
] as const;

type Show = "all" | "missing" | "unwatched";
const SORTS = {
  added: { key: "ADDED", direction: "DESC", label: "library.sortAdded" },
  name: { key: "TITLE", direction: "ASC", label: "library.sortName" },
  year: { key: "YEAR", direction: "DESC", label: "library.sortYear" },
} as const;
const PAGE = 60;

function filterFor(show: Show) {
  if (show === "missing") return { monitored: null, contentStatuses: [], presences: ["MISSING"] };
  if (show === "unwatched") return { monitored: false, contentStatuses: [] };
  return null;
}

export default function LibraryView() {
  const t = useTranslate();
  const [params, setParams] = useSearchParams();
  const search = params.get("q")?.trim() || null;
  const [facet, setFacet] = useState<string | null>(null);
  const [show, setShow] = useState<Show>("all");
  const [sort, setSort] = useState<keyof typeof SORTS>("added");
  const [limit, setLimit] = useState(PAGE);

  const variables = useMemo(
    () => ({
      facet,
      query: search,
      filter: filterFor(show),
      sort: { key: SORTS[sort].key, direction: SORTS[sort].direction },
      limit,
      offset: 0,
    }),
    [facet, search, show, sort, limit],
  );
  // Cached pages show at once when Library is opened again, then refresh.
  const [{ data, fetching, error }] = useQuery<TitlesResult>({
    query: libraryTitlesQuery,
    variables,
    requestPolicy: "cache-and-network",
  });
  const titles = data?.titles;
  const counts = titles?.filterCounts;

  const pick = (next: () => void) => {
    next();
    setLimit(PAGE);
  };

  return (
    <div className="nx nx-page">
      <h1>
        {t("library.title")}
        {search ? (
          <span style={{ fontSize: "0.55em", color: "var(--quiet)", fontWeight: 600 }}> {t("library.matching", { query: search })}</span>
        ) : null}
      </h1>

      <div className="nx-filters" role="toolbar" aria-label={t("library.filterLabel")}>
        {TYPES.map((type) => (
          <button
            key={type.label}
            type="button"
            className="nx-chip"
            aria-pressed={facet === type.id}
            onClick={() => pick(() => setFacet(type.id))}
          >
            {t(type.label)}
          </button>
        ))}
        <span style={{ width: 12 }} aria-hidden="true" />
        <button type="button" className="nx-chip" aria-pressed={show === "missing"} onClick={() => pick(() => setShow(show === "missing" ? "all" : "missing"))}>
          {t("library.missing")} {counts ? <span className="c num">{counts.missing}</span> : null}
        </button>
        <button type="button" className="nx-chip" aria-pressed={show === "unwatched"} onClick={() => pick(() => setShow(show === "unwatched" ? "all" : "unwatched"))}>
          {t("library.notWatching")} {counts ? <span className="c num">{counts.unmonitored}</span> : null}
        </button>
        {search ? (
          <button type="button" className="nx-chip" onClick={() => setParams({})}>
            {t("library.clearSearch")}
          </button>
        ) : null}
        <select className="nx-select" value={sort} onChange={(event) => pick(() => setSort(event.target.value as keyof typeof SORTS))} aria-label={t("library.sort")}>
          {Object.entries(SORTS).map(([id, option]) => (
            <option key={id} value={id}>
              {t(option.label)}
            </option>
          ))}
        </select>
      </div>

      {error ? <p className="nx-empty">{t("home.loadFailed", { message: error.message })}</p> : null}
      {fetching && !titles ? <p className="nx-empty">{t("library.loading")}</p> : null}
      {titles && titles.items.length === 0 ? (
        <p className="nx-empty">{show === "missing" ? t("library.missingNone") : t("library.noMatch")}</p>
      ) : null}

      <div className="nx-grid">
        {titles?.items.map((title) => {
          const total = title.episodesTotal ?? 0;
          const owned = title.episodesOwned ?? 0;
          const sub =
            title.facet === "MOVIE"
              ? (title.year ?? "")
              : total > 0
                ? t("library.episodesOwned", { owned, total })
                : (title.year ?? "");
          return (
            <Link key={title.id} to={titleHref(title)}>
              <NextPoster
                name={title.name}
                src={title.posterUrl}
                facet={title.facet}
                dim={!title.monitored}
                missing={show === "missing"}
              />
              <p className="nx-cap">
                <b title={title.name}>{title.name}</b>
                <span className="num">{sub}</span>
                {!title.monitored ? ` · ${t("home.notWatching")}` : ""}
              </p>
            </Link>
          );
        })}
      </div>

      {titles?.hasMore ? (
        <div className="nx-more">
          <button type="button" className="nx-btn" onClick={() => setLimit(limit + PAGE)} disabled={fetching}>
            {fetching ? t("calendarList.loading") : t("library.showMore", { shown: titles.items.length, total: titles.totalCount })}
          </button>
        </div>
      ) : null}
    </div>
  );
}
