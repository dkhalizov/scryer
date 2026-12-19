import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router";
import { useMutation, useQuery } from "urql";
import { ConfirmDialog } from "@/components/common/confirm-dialog";
import { useTranslate } from "@/lib/context/translate-context";
import { useGlobalStatus } from "@/lib/context/global-status-context";
import { userFacingGraphQlErrorMessage } from "@/lib/graphql/error-message";
import { markTrackedDownloadFailedMutation, triggerAcquisitionSearchMutation } from "@/lib/graphql/mutations";
import {
  calendarEpisodesQuery,
  dashboardRecentImportsQuery,
  dashboardStorageQuery,
  downloadQueuePageQuery,
  wantedItemsQuery,
} from "@/lib/graphql/queries";
import {
  buildHomeModel,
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
import { NextPoster } from "./poster";
import "./home.css";

const REFRESH_MS = 15_000;

// ponytail: polls every 15 s; switch to the downloadQueue subscription if the
// queue ever needs second-by-second progress here.
function usePolled<T>(query: string, variables?: Record<string, unknown>) {
  const [result, reexecute] = useQuery<T>({ query, variables, requestPolicy: "cache-and-network" });
  useEffect(() => {
    const timer = window.setInterval(() => reexecute({ requestPolicy: "network-only" }), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [reexecute]);
  return [result, reexecute] as const;
}

type Translate = ReturnType<typeof useTranslate>;

/** A translated sentence with its number set as a coloured block. */
function Counted({ text, count, tone }: { text: string; count: number; tone: string }) {
  const at = text.indexOf(String(count));
  if (at < 0) return <>{text}</>;
  return (
    <>
      {text.slice(0, at)}
      <b className={`n-${tone} num`}>{count}</b>
      {text.slice(at + String(count).length)}
    </>
  );
}

function Summary({ arrived, problems, active, t }: { arrived: number; problems: number; active: number; t: Translate }) {
  const parts: React.ReactNode[] = [];
  parts.push(
    arrived > 0 ? (
      <Counted key="a" text={t("home.summary.arrived", { count: arrived })} count={arrived} tone="arrived" />
    ) : (
      t("home.summary.nothingArrived")
    ),
  );
  if (problems === 0 && active === 0) {
    parts.push(" ", t("home.summary.allCaughtUp"));
  } else {
    parts.push(" ");
    if (problems > 0) {
      parts.push(<Counted key="p" text={t("home.summary.needYou", { count: problems })} count={problems} tone="problem" />);
      parts.push(active > 0 ? ", " : ".");
    }
    if (active > 0) {
      parts.push(<Counted key="d" text={t("home.summary.downloading", { count: active })} count={active} tone="active" />, ".");
    }
  }
  return (
    <h1 aria-live="polite">
      {parts.map((part, index) => (
        <Fragment key={index}>{part}</Fragment>
      ))}
    </h1>
  );
}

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
  const now = useMemo(() => new Date(), []);
  const week = useMemo(() => upcomingWindow(now, 7), [now]);
  const [confirming, setConfirming] = useState<HomeProblem | null>(null);
  const [busy, setBusy] = useState(false);

  const [queue, refetchQueue] = usePolled<{ downloadQueuePage: { items: HomeQueueItem[] } }>(downloadQueuePageQuery, {
    limit: 50,
    scryerSubmittedOnly: false,
  });
  const [imports] = usePolled<{ dashboardRecentImports: HomeImport[] }>(dashboardRecentImportsQuery, { limit: 24 });
  const [wanted, refetchWanted] = usePolled<{ wantedItems: { items: HomeWantedItem[]; totalCount: number } }>(
    wantedItemsQuery,
    { wantedKind: "MISSING", limit: 50, offset: 0 },
  );
  const [storage] = useQuery<{ storageRoots: HomeStorageRoot[] }>({ query: dashboardStorageQuery });
  const [calendar] = useQuery<{ calendarEpisodes: CalendarEpisode[] }>({
    query: calendarEpisodesQuery,
    variables: { startDate: isoDate(week.start), endDate: isoDate(week.end) },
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
  const loading = !queue.data && queue.fetching;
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
      setGlobalStatus(t("home.status.searchStarted", { title: problem.titleName }));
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
    setGlobalStatus(t("home.status.tryAnotherStarted", { title: item.titleName }));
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

  return (
    <div className="nx nx-page">
      <div className="nx-hello">
        {loading ? (
          <h1>{t("home.loading")}</h1>
        ) : (
          <Summary arrived={model.arrivedRecentCount} problems={model.problems.length} active={model.downloads.length} t={t} />
        )}
        {model.fullRoots.map((root) => (
          <p className="nx-warn" key={root.path}>
            <span className="dot" aria-hidden="true">
              !
            </span>
            <span>
              {t("home.fullRoot", {
                name: root.libraryName ?? root.path,
                percent: Math.round((root.usedBytes / root.totalBytes) * 100),
                free: formatBytes(root.totalBytes - root.usedBytes),
              })}{" "}
              <Link className="nx-link" to="/automation/rules/maintenance">
                {t("home.fullRootAction")}
              </Link>
            </span>
          </p>
        ))}
      </div>
      {error ? <p className="nx-empty">{t("home.loadFailed", { message: error.message })}</p> : null}

      <div className="nx-cols">
        <div>
          <section className="nx-section" aria-labelledby="home-need">
            <h2 id="home-need">
              {t("home.needsYou")}
              {model.problems.length > 0 ? <span className="num">{model.problems.length}</span> : null}
            </h2>
            {model.problems.length === 0 ? (
              <p className="nx-empty">{t("home.needsYouNone")}</p>
            ) : (
              <ul className="nx-need">
                {model.problems.map((problem) => (
                  <li key={problem.key}>
                    <NextPoster name={problem.titleName} facet={problem.facet} small />
                    <div>
                      <h3>
                        {problemTitle(problem)}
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
                ))}
              </ul>
            )}
          </section>

          <section className="nx-section" aria-labelledby="home-arrived">
            <h2 id="home-arrived">
              {t("home.arrived")} <span>{t("home.arrivedHint")}</span>
            </h2>
            {model.arrivals.length === 0 ? (
              <p className="nx-empty">{t("home.arrivedNone")}</p>
            ) : (
              <div className="nx-arrived">
                {model.arrivals.slice(0, 8).map((arrival) => (
                  <div key={arrival.titleId}>
                    <NextPoster name={arrival.titleName} src={arrival.posterUrl} facet={arrival.facet} />
                    <p className="nx-cap">
                      <b title={arrival.titleName}>{arrival.titleName}</b>
                      {[episodeRanges(arrival.episodes), ago(arrival.latestAt, now, t)].filter(Boolean).join(" · ")}
                    </p>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>

        <div>
          <section className="nx-section" aria-labelledby="home-dl">
            <h2 id="home-dl">
              {t("home.downloading")}
              {model.downloads.length > 0 ? <span className="num">{model.downloads.length}</span> : null}
            </h2>
            {model.downloads.length === 0 ? (
              <p className="nx-empty">{t("home.downloadingNone")}</p>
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

          <section className="nx-section" aria-labelledby="home-next">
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
                      <i
                        className="nx-pip"
                        style={{ background: episode.titleFacet === "ANIME" ? "var(--anime)" : "var(--series)" }}
                      />
                      <b>{episode.titleName}</b> S{episode.seasonNumber} E{episode.episodeNumber}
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
