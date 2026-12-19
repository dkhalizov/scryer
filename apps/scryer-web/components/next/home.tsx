import { Fragment, useEffect, useMemo } from "react";
import { Link } from "react-router";
import { useQuery } from "urql";
import {
  calendarEpisodesQuery,
  dashboardRecentImportsQuery,
  dashboardStorageQuery,
  downloadQueuePageQuery,
} from "@/lib/graphql/queries";
import {
  buildHomeModel,
  formatBytes,
  formatRemaining,
  summarySentence,
  type HomeImport,
  type HomeQueueItem,
  type HomeStorageRoot,
} from "@/lib/next/home-model";
import { NextPoster } from "./poster";
import { useDemoAction } from "./next-app";
import { dayLabel, isoDate, upcomingWindow, type CalendarEpisode } from "./calendar";

const REFRESH_MS = 15_000;

function usePolled<T>(query: string, variables?: Record<string, unknown>) {
  const [result, reexecute] = useQuery<T>({ query, variables, requestPolicy: "cache-and-network" });
  useEffect(() => {
    const timer = window.setInterval(() => reexecute({ requestPolicy: "network-only" }), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [reexecute]);
  return result;
}

function since(iso: string, now: Date) {
  const minutes = Math.round((now.getTime() - Date.parse(iso)) / 60_000);
  if (minutes < 60) return `${Math.max(minutes, 1)} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  return new Date(iso).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}

function episodeLabel(entry: HomeImport) {
  const s = entry.episode?.seasonNumber;
  const e = entry.episode?.episodeNumber;
  if (s == null || e == null) return null;
  return `S${s} E${e}`;
}

const FIX_LABEL = { stuck: "Try another copy", import: "Choose the file", failed: "Search again" } as const;

export function NextHome() {
  const demo = useDemoAction();
  const now = useMemo(() => new Date(), []);
  const window14 = useMemo(() => upcomingWindow(now, 7), [now]);

  const queue = usePolled<{ downloadQueuePage: { items: HomeQueueItem[] } }>(downloadQueuePageQuery, {
    limit: 50,
    scryerSubmittedOnly: false,
  });
  const imports = usePolled<{ dashboardRecentImports: HomeImport[] }>(dashboardRecentImportsQuery, { limit: 12 });
  const [storage] = useQuery<{ storageRoots: HomeStorageRoot[] }>({ query: dashboardStorageQuery });
  const [calendar] = useQuery<{ calendarEpisodes: CalendarEpisode[] }>({
    query: calendarEpisodesQuery,
    variables: { startDate: isoDate(window14.start), endDate: isoDate(window14.end) },
  });

  const model = useMemo(
    () =>
      buildHomeModel({
        now,
        queue: queue.data?.downloadQueuePage.items ?? [],
        imports: imports.data?.dashboardRecentImports ?? [],
        roots: storage.data?.storageRoots ?? [],
      }),
    [now, queue.data, imports.data, storage.data],
  );
  const loading = !queue.data && queue.fetching;
  const error = queue.error ?? imports.error;
  const upcoming = (calendar.data?.calendarEpisodes ?? [])
    .filter((episode) => episode.airDate && episode.airDate >= isoDate(now))
    .sort((a, b) => (a.airDate ?? "").localeCompare(b.airDate ?? ""))
    .slice(0, 6);

  return (
    <main className="nx-page">
      <div className="nx-hello">
        <h1 aria-live="polite">
          {loading
            ? "Checking what happened…"
            : summarySentence(model).map((part, index) =>
                part.tone ? (
                  <Fragment key={index}>
                    <b className={`n-${part.tone} num`}>{part.text.split(" ")[0]}</b>
                    {part.text.includes(" ") ? ` ${part.text.split(" ").slice(1).join(" ")}` : ""}
                  </Fragment>
                ) : (
                  <Fragment key={index}>{part.text}</Fragment>
                ),
              )}
        </h1>
        {model.fullRoots.map((root) => (
          <p className="nx-warn" key={root.path}>
            <span className="dot" aria-hidden="true">!</span>
            <span>
              {root.libraryName ?? root.path} is {Math.round((root.usedBytes / root.totalBytes) * 100)}% full,{" "}
              {formatBytes(root.totalBytes - root.usedBytes)} left.{" "}
              <Link className="nx-link" to="/automation/rules">
                See what can go
              </Link>
            </span>
          </p>
        ))}
      </div>
      {error ? <p className="nx-empty">Could not load: {error.message}</p> : null}

      <div className="nx-cols">
        <div>
          <section className="nx-section" aria-labelledby="nx-need">
            <h2 id="nx-need">
              Needs you <span>{model.problems.length === 0 ? "nothing right now" : `${model.problems.length}`}</span>
            </h2>
            {model.problems.length === 0 ? (
              <p className="nx-empty">Nothing is stuck or failed. Scryer will tell you here if something is.</p>
            ) : (
              <ul className="nx-need">
                {model.problems.map((problem) => (
                  <li key={problem.item.id}>
                    <NextPoster name={problem.item.titleName} facet={problem.item.facet} small />
                    <div>
                      <h3>
                        {problem.item.titleName}
                        <span className="nx-state">{problem.label}</span>
                      </h3>
                      <p>{problem.detail}</p>
                    </div>
                    <div className="nx-acts">
                      <button type="button" className="nx-link" onClick={() => demo("Remove")}>
                        Remove
                      </button>
                      <button type="button" className="nx-btn" onClick={() => demo(FIX_LABEL[problem.kind])}>
                        {FIX_LABEL[problem.kind]}
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </section>

          <section className="nx-section" aria-labelledby="nx-arrived">
            <h2 id="nx-arrived">
              Arrived <span>latest first</span>
            </h2>
            {model.arrived.length === 0 ? (
              <p className="nx-empty">Nothing has arrived yet.</p>
            ) : (
              <div className="nx-arrived">
                {model.arrived.slice(0, 8).map((entry) => (
                  <div key={entry.id}>
                    <NextPoster name={entry.titleName} src={entry.posterUrl} facet={entry.facet} />
                    <p className="nx-cap">
                      <b title={entry.titleName}>{entry.titleName}</b>
                      {[episodeLabel(entry), since(entry.occurredAt, now)].filter(Boolean).join(" · ")}
                    </p>
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>

        <div>
          <section className="nx-section" aria-labelledby="nx-dl">
            <h2 id="nx-dl">
              Downloading <span>{model.downloads.length}</span>
            </h2>
            {model.downloads.length === 0 ? (
              <p className="nx-empty">Nothing is downloading.</p>
            ) : (
              <ul className="nx-list">
                {model.downloads.slice(0, 8).map(({ item, label }) => (
                  <li key={item.id}>
                    <div className="nx-row">
                      <b title={item.titleName}>{item.titleName}</b>
                      <span className="num">
                        {item.displayState === "DOWNLOADING"
                          ? (formatRemaining(item.remainingSeconds) ?? `${Math.round(item.progressPercent)}%`)
                          : label}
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
          </section>

          <section className="nx-section" aria-labelledby="nx-next">
            <h2 id="nx-next">
              Coming up <span>next 7 days</span>
            </h2>
            {upcoming.length === 0 ? (
              <p className="nx-empty">No episodes air in the next week.</p>
            ) : (
              <ul className="nx-list">
                {upcoming.map((episode) => (
                  <li key={episode.id} className="nx-day">
                    <span className="d">{dayLabel(episode.airDate!)}</span>
                    <span>
                      <i className="nx-pip" style={{ background: episode.titleFacet === "ANIME" ? "var(--anime)" : "var(--series)" }} />
                      <b>{episode.titleName}</b> S{episode.seasonNumber} E{episode.episodeNumber}
                    </span>
                    <em>{episode.monitored ? "" : "not watching"}</em>
                  </li>
                ))}
              </ul>
            )}
            <p style={{ marginTop: 12 }}>
              <Link className="nx-link" to="/next/calendar">
                Open the calendar
              </Link>
            </p>
          </section>
        </div>
      </div>
    </main>
  );
}
