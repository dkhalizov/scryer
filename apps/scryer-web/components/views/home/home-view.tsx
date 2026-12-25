import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router";
import { useMutation, useQuery } from "urql";
import { ConfirmDialog } from "@/components/common/confirm-dialog";
import { useTranslate } from "@/lib/context/translate-context";
import { useGlobalStatus } from "@/lib/context/global-status-context";
import { useInstanceFeatures } from "@/lib/context/instance-features-context";
import { useReactiveRefresh } from "@/lib/context/reactive-refresh-context";
import { userFacingGraphQlErrorMessage } from "@/lib/graphql/error-message";
import { markTrackedDownloadFailedMutation, triggerAcquisitionSearchMutation } from "@/lib/graphql/mutations";
import {
  calendarEpisodesQuery,
  dashboardRecentImportsQuery,
  dashboardStorageQuery,
  downloadQueuePageQuery,
  downloadQueueSyncSubscription,
  wantedItemsQuery,
} from "@/lib/graphql/queries";
import { useDeferredWsSubscription } from "@/lib/hooks/use-deferred-ws-subscription";
import { useNow } from "@/lib/hooks/use-now";
import { useUnansweredClients } from "@/lib/hooks/use-unanswered-clients";
import { useImportHistorySubscription } from "@/lib/hooks/use-import-history-subscription";
import { createPokeRefresh } from "@/lib/utils/home-refresh";
import { overviewLink } from "@/lib/utils/overview-route-target";
import {
  HOME_IMPORT_LIMIT,
  buildHomeModel,
  episodeCode,
  episodeRanges,
  formatBytes,
  readableRelease,
  remainingParts,
  type HomeImport,
  type HomeProblem,
  type HomeQueueItem,
  type HomeStorageRoot,
  type HomeWantedItem,
} from "@/lib/utils/home-model";
import { dayLabel, isoDate, upcomingWindow, type CalendarEpisode } from "./calendar-list-view";
import { FacetPip, NextPoster } from "./poster";
import "./home.css";

// The old polling rate, now the most a change can make Home refetch (P94).
const REFRESH_MS = 15_000;

/**
 * A query that refetches when poked (see home-refresh.ts), and every `everyMs`
 * when given; becoming visible pokes once, a hidden tab does not refetch.
 */
function usePoked<T>(query: string, variables?: Record<string, unknown>, everyMs?: number) {
  const [result, reexecute] = useQuery<T>({ query, variables, requestPolicy: "cache-and-network" });
  const pokeRef = useRef(() => {});
  useEffect(() => {
    const refresh = createPokeRefresh({
      run: () => reexecute({ requestPolicy: "network-only" }),
      floorMs: REFRESH_MS,
      isHidden: () => document.hidden,
    });
    pokeRef.current = refresh.poke;
    document.addEventListener("visibilitychange", refresh.poke);
    const timer = everyMs ? window.setInterval(refresh.poke, everyMs) : undefined;
    return () => {
      pokeRef.current = () => {};
      document.removeEventListener("visibilitychange", refresh.poke);
      window.clearInterval(timer);
      refresh.stop();
    };
  }, [reexecute, everyMs]);
  const poke = useCallback(() => pokeRef.current(), []);
  return [result, reexecute, poke] as const;
}

/**
 * What pokes Home: the queue follows downloadQueueSync (every progress tick
 * bumps its revision), arrivals follow import events, and the event feed's
 * catch-up runs (reconnect, or its interval while the socket is down) poke
 * both. "Not found yet" keeps its 15 s timer: a background search that finds
 * nothing publishes no event on the live feed.
 */
function useHomeChanges(queueRevision: number | undefined, pokeQueue: () => void, pokeImports: () => void) {
  const { registerReactiveRefresh } = useReactiveRefresh();
  useImportHistorySubscription(pokeImports);
  useEffect(
    () => registerReactiveRefresh({ aliasKey: "home:queue", predicate: () => false, run: pokeQueue }),
    [registerReactiveRefresh, pokeQueue],
  );
  useDeferredWsSubscription<{ data?: { downloadQueueSync?: { revision: number } } }>({
    requestKey: "downloadQueueSync:home",
    request: { query: downloadQueueSyncSubscription },
    onNext(result) {
      const revision = result.data?.downloadQueueSync?.revision;
      if (revision != null && queueRevision != null && revision > queueRevision) pokeQueue();
    },
    onError(error) {
      console.error("[home] download queue sync error:", error);
    },
  });
}

type Translate = ReturnType<typeof useTranslate>;

function ago(iso: string, now: Date, t: Translate) {
  const minutes = Math.max(1, Math.round((now.getTime() - Date.parse(iso)) / 60_000));
  if (minutes < 60) return t("home.ago.minutes", { count: minutes });
  const hours = Math.round(minutes / 60);
  if (hours < 24) return t("home.ago.hours", { count: hours });
  return new Date(iso).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}

function remaining(seconds: number | null, t: Translate) {
  const parts = remainingParts(seconds);
  if (!parts) return null;
  return t(`home.remaining.${parts.unit}`, { count: parts.count });
}

const STATE_KEY = {
  stuck: "home.state.stuck",
  import: "home.state.import",
  failed: "home.state.failed",
  notFound: "home.state.notFound",
} as const;

export default function HomeView() {
  const t = useTranslate();
  const setGlobalStatus = useGlobalStatus();
  const now = useNow(60_000);
  const unanswered = useUnansweredClients();
  // Maintenance rules, which the disk warning links to, are experimental.
  const { experimentalFeaturesEnabled } = useInstanceFeatures();
  const week = useMemo(() => upcomingWindow(now, 7), [now]);
  const [confirming, setConfirming] = useState<HomeProblem | null>(null);
  const [busy, setBusy] = useState(false);

  const [queue, refetchQueue, pokeQueue] = usePoked<{ downloadQueuePage: { items: HomeQueueItem[]; revision: number } }>(
    downloadQueuePageQuery,
    { limit: 50, scryerSubmittedOnly: false },
  );
  const [imports, , pokeImports] = usePoked<{ dashboardRecentImports: HomeImport[] }>(dashboardRecentImportsQuery, {
    limit: HOME_IMPORT_LIMIT,
  });
  const [wanted, refetchWanted] = usePoked<{ wantedItems: { items: HomeWantedItem[]; totalCount: number } }>(
    wantedItemsQuery,
    { wantedKind: "MISSING", sort: "LAST_SEARCH_DESC", limit: 50, offset: 0 },
    REFRESH_MS,
  );
  useHomeChanges(queue.data?.downloadQueuePage.revision, pokeQueue, pokeImports);
  // Cached results show at once when Home is opened again, then refresh.
  const [storage] = useQuery<{ storageRoots: HomeStorageRoot[] }>({ query: dashboardStorageQuery, requestPolicy: "cache-and-network" });
  const [calendar] = useQuery<{ calendarEpisodes: CalendarEpisode[] }>({
    query: calendarEpisodesQuery,
    variables: { startDate: isoDate(week.start), endDate: isoDate(week.end) },
    requestPolicy: "cache-and-network",
  });
  const [, markFailed] = useMutation(markTrackedDownloadFailedMutation);
  const [, triggerSearch] = useMutation(triggerAcquisitionSearchMutation);

  const model = useMemo(
    () =>
      buildHomeModel({
        now,
        queue: queue.data?.downloadQueuePage.items ?? [],
        imports: imports.data?.dashboardRecentImports ?? [],
        wanted: wanted.data?.wantedItems.items ?? [],
        roots: storage.data?.storageRoots ?? [],
      }),
    [now, queue.data, imports.data, wanted.data, storage.data],
  );
  const error = queue.error ?? imports.error ?? wanted.error;
  const today = isoDate(now);
  const upcoming = (calendar.data?.calendarEpisodes ?? [])
    .filter((episode) => episode.airDate && episode.airDate.slice(0, 10) >= today)
    .sort((a, b) => (a.airDate ?? "").localeCompare(b.airDate ?? ""))
    .slice(0, 6);

  const searchNow = useCallback(
    async (problem: HomeProblem) => {
      if (problem.kind !== "notFound") return;
      const results = await Promise.all(
        problem.wanted.map((item) => triggerSearch({ input: { wantedItemId: item.id } })),
      );
      const failed = results.find((result) => result.error)?.error;
      if (failed) {
        setGlobalStatus(userFacingGraphQlErrorMessage(failed, t("status.queueFailed"), t), { level: "ERROR" });
        return;
      }
      setGlobalStatus(t("home.status.searchStarted", { title: problem.titleName }), { level: "SUCCESS" });
      refetchWanted({ requestPolicy: "network-only" });
    },
    [refetchWanted, setGlobalStatus, t, triggerSearch],
  );

  const tryAnotherCopy = useCallback(async () => {
    if (!confirming || confirming.kind === "notFound") return;
    const { item } = confirming;
    setBusy(true);
    const result = await markFailed({
      input: {
        clientId: item.clientId,
        clientType: item.clientType,
        downloadClientItemId: item.downloadClientItemId,
        skipReacquire: false,
      },
    });
    setBusy(false);
    setConfirming(null);
    if (result.error) {
      setGlobalStatus(userFacingGraphQlErrorMessage(result.error, t("queue.markFailedFailed"), t), { level: "ERROR" });
      return;
    }
    setGlobalStatus(t("home.status.tryAnotherStarted", { title: item.titleName }), { level: "SUCCESS" });
    refetchQueue({ requestPolicy: "network-only" });
  }, [confirming, markFailed, refetchQueue, setGlobalStatus, t]);

  function problemDetail(problem: HomeProblem) {
    if (problem.kind === "notFound") {
      const latest = problem.wanted.reduce((a, b) => (Date.parse(a.lastSearchAt!) >= Date.parse(b.lastSearchAt!) ? a : b));
      return t("home.detail.notFound", { when: ago(latest.lastSearchAt!, now, t) });
    }
    return problem.detail ?? t(`home.detail.${problem.kind}`);
  }

  function problemTitle(problem: HomeProblem) {
    if (problem.kind !== "notFound") return problem.titleName;
    const episodes = problem.wanted.flatMap((item) =>
      item.seasonNumber != null && item.episodeNumber != null
        ? [{ seasonNumber: item.seasonNumber, episodeNumber: item.episodeNumber }]
        : [],
    );
    return episodes.length ? `${problem.titleName} · ${episodeRanges(episodes)}` : problem.titleName;
  }

  function problemLink(problem: HomeProblem) {
    if (problem.kind !== "notFound") {
      return problem.item.titleId ? overviewLink({ id: problem.item.titleId, facet: problem.facet }) : null;
    }
    const [item] = problem.wanted;
    return overviewLink({ id: item.titleId, facet: item.titleFacet, slug: item.titleSlug, librarySlug: item.librarySlug });
  }

  function problemAction(problem: HomeProblem) {
    if (problem.kind === "notFound") {
      return (
        <button type="button" className="nx-btn" onClick={() => void searchNow(problem)}>
          {t("home.action.searchNow")}
        </button>
      );
    }
    if (problem.kind === "import") {
      return (
        <Link className="nx-btn" to="/activity/import">
          {t("home.action.fixImport")}
        </Link>
      );
    }
    if (problem.item.importActions?.markFailed && problem.item.downloadClientItemId) {
      return (
        <button type="button" className="nx-btn" onClick={() => setConfirming(problem)}>
          {t("home.action.tryAnother")}
        </button>
      );
    }
    return null;
  }

  function renderArrivals(arrivals: typeof model.arrivals) {
    return (
      <div className="nx-arrived">
        {arrivals.slice(0, 8).map((arrival) => (
          <Link key={arrival.titleId} {...overviewLink({ id: arrival.titleId, facet: arrival.facet })}>
            <NextPoster name={arrival.titleName} src={arrival.posterUrl} facet={arrival.facet} />
            <p className="nx-cap">
              <b title={arrival.titleName}>{arrival.titleName}</b>
              {[episodeRanges(arrival.episodes), ago(arrival.latestAt, now, t)].filter(Boolean).join(" · ")}
            </p>
          </Link>
        ))}
      </div>
    );
  }

  return (
    <div className="nx nx-page">
      <div className="nx-hello">
        <h1>{t("topNav.home")}</h1>
        {model.unreachableRoots.map((path) => (
          <p className="nx-warn" key={path}>
            <span className="dot" aria-hidden="true">
              !
            </span>
            <span>{t("home.rootUnreachable", { path })}</span>
          </p>
        ))}
        {model.fullRoots.map((root) => (
          <p className="nx-warn" key={root.key}>
            <span className="dot" aria-hidden="true">
              !
            </span>
            <span>
              {t("home.fullRoot", {
                name: root.names.join(", "),
                percent: Math.round((root.usedBytes / root.totalBytes) * 100),
                free: formatBytes(root.totalBytes - root.usedBytes, document.documentElement.lang || undefined),
              })}{" "}
              {experimentalFeaturesEnabled ? (
                <Link className="nx-link" to="/automation/rules/maintenance">
                  {t("home.fullRootAction")}
                </Link>
              ) : null}
            </span>
          </p>
        ))}
        {unanswered.length > 0 ? (
          <p className="nx-warn" role="status">
            <span className="dot" aria-hidden="true">
              !
            </span>
            <span>
              {t("downloads.clientNotAnswering", { names: unanswered.join(", ") })}{" "}
              <Link className="nx-link" to="/integrations/download-clients">
                {t("downloads.openClients")}
              </Link>
            </span>
          </p>
        ) : null}
      </div>
      {error ? <p className="nx-empty">{t("home.loadFailed", { message: error.message })}</p> : null}

      <div className="nx-cols">
        <div>
          <section className="nx-section nx-s-need" aria-labelledby="home-need">
            <h2 id="home-need">
              {t("home.needsYou")}
              {model.problemCount > 0 ? <span className="num">{model.problemCount}</span> : null}
            </h2>
            {model.problems.length === 0 ? (
              <p className="nx-empty">{t(unanswered.length > 0 ? "downloads.notVisible" : "home.needsYouNone")}</p>
            ) : (
              <ul className="nx-need">
                {model.problems.map((problem) => {
                  const link = problemLink(problem);
                  return (
                    <li key={problem.key}>
                      <div>
                        <h3>
                          <span>
                            <FacetPip facet={problem.facet} />
                            {link ? <Link {...link}>{problemTitle(problem)}</Link> : problemTitle(problem)}
                          </span>
                          <span className="nx-state">{t(STATE_KEY[problem.kind])}</span>
                        </h3>
                        <p>{problemDetail(problem)}</p>
                      </div>
                      <div className="nx-acts">
                        <Link className="nx-link" to={problem.kind === "notFound" ? "/wanted" : "/activity"}>
                          {t("home.action.details")}
                        </Link>
                        {problemAction(problem)}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
            {model.problemCount > model.problems.length ? (
              <p className="nx-after">
                <Link className="nx-link" to="/wanted">
                  {t("home.needsYouMore", { count: model.problemCount - model.problems.length })}
                </Link>
              </p>
            ) : null}
          </section>

          <section className="nx-section nx-s-arrived" aria-labelledby="home-arrived">
            <h2 id="home-arrived">
              {t("home.arrived")}
              {model.arrivedRecentCount > 0 ? (
                <span className="num">
                  {model.arrivedRecentCount}
                  {model.arrivedRecentCapped ? "+" : ""}
                </span>
              ) : null}
              <span>{t("home.arrivedHint")}</span>
            </h2>
            {model.arrivals.length === 0 ? <p className="nx-empty">{t("home.arrivedNone")}</p> : renderArrivals(model.arrivals)}
            {model.earlierArrivals.length > 0 ? (
              <>
                <h3 className="nx-sub">{t("home.arrivedEarlier")}</h3>
                {renderArrivals(model.earlierArrivals)}
              </>
            ) : null}
          </section>
        </div>

        <div>
          <section className="nx-section nx-s-dl" aria-labelledby="home-dl">
            <h2 id="home-dl">
              {t("home.downloading")}
              {model.downloads.length > 0 ? <span className="num">{model.downloads.length}</span> : null}
            </h2>
            {model.downloads.length === 0 ? (
              <p className="nx-empty">{t(unanswered.length > 0 ? "downloads.notVisible" : "home.downloadingNone")}</p>
            ) : (
              <ul className="nx-list">
                {model.downloads.slice(0, 8).map(({ item, state }) => (
                  <li key={item.id}>
                    <div className="nx-row">
                      <b title={item.titleName}>{readableRelease(item.titleName)}</b>
                      <span className="num">
                        {state === "downloading"
                          ? (remaining(item.remainingSeconds, t) ?? `${Math.round(item.progressPercent)}%`)
                          : t(`home.download.${state}`)}
                      </span>
                    </div>
                    <div
                      className="nx-bar"
                      role="progressbar"
                      aria-valuenow={Math.round(item.progressPercent)}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-label={item.titleName}
                    >
                      <i style={{ width: `${Math.min(100, Math.max(2, item.progressPercent))}%` }} />
                    </div>
                  </li>
                ))}
              </ul>
            )}
            <p className="nx-after">
              <Link className="nx-link" to="/activity">
                {t("home.seeAllActivity")}
              </Link>
            </p>
          </section>

          <section className="nx-section nx-s-next" aria-labelledby="home-next">
            <h2 id="home-next">
              {t("home.comingUp")} <span>{t("home.comingUpHint")}</span>
            </h2>
            {upcoming.length === 0 ? (
              <p className="nx-empty">{t("home.comingUpNone")}</p>
            ) : (
              <ul className="nx-list">
                {upcoming.map((episode) => (
                  <li key={episode.id} className="nx-day">
                    <span className="d">{dayLabel(episode.airDate!)}</span>
                    <span>
                      <FacetPip facet={episode.titleFacet} />
                      <b>{episode.titleName}</b> {episodeCode(episode)}
                    </span>
                    <em>{episode.monitored ? "" : t("home.notWatching")}</em>
                  </li>
                ))}
              </ul>
            )}
            <p className="nx-after">
              <Link className="nx-link" to="/calendar">
                {t("home.openCalendar")}
              </Link>
            </p>
          </section>
        </div>
      </div>

      <ConfirmDialog
        open={confirming !== null}
        title={t("home.confirm.tryAnotherTitle", { title: confirming?.titleName ?? "" })}
        description={t("home.confirm.tryAnotherBody")}
        confirmLabel={t("home.action.tryAnother")}
        cancelLabel={t("home.confirm.cancel")}
        isBusy={busy}
        onConfirm={tryAnotherCopy}
        onCancel={() => setConfirming(null)}
      />
    </div>
  );
}
