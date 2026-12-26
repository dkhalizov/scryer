import * as React from "react";
import { UserCheck } from "lucide-react";
import { useQuery } from "urql";

import { ActionTooltip } from "@/components/ui/tooltip";
import { useTranslate } from "@/lib/context/translate-context";
import { useUiDateTimeFormat } from "@/lib/context/ui-settings-context";
import { titleWatchedByQuery } from "@/lib/graphql/queries";
import { useSessionUser } from "@/lib/hooks/use-auth";
import { cn } from "@/lib/utils";
import { formatUiDateTime } from "@/lib/utils/date-format";
import { canSeeWatchHistory } from "@/lib/utils/permissions";
import {
  seasonWatchedBy,
  watchAccountName,
  type EpisodeWatchedBy,
  type TitleWatchedBy,
  type WatchHistoryStatus,
} from "@/lib/utils/watched-by";

/**
 * One line of "name 5/8" per person. A history that was not read has no
 * `watchedBy` and shows nothing, so only a real read says nobody watched.
 */
export function WatchedByLine({
  watchedBy,
  className,
}: {
  watchedBy?: TitleWatchedBy | null;
  className?: string;
}) {
  const t = useTranslate();
  if (!watchedBy || watchedBy.episodeCount === 0) return null;
  const people = watchedBy.watchers
    .map(
      (watcher) =>
        `${watchAccountName(t, watcher.account)} ${watcher.watchedEpisodes}/${watchedBy.episodeCount}`,
    )
    .join(" · ");
  return (
    <span
      data-ui="watched-by"
      title={
        people
          ? `${t("watchedBy.label")}: ${people} · ${t("watchedBy.counted")}`
          : undefined
      }
      className={cn(
        "block truncate text-[11.5px] font-normal tabular-nums text-[var(--scry-faint)]",
        className,
      )}
    >
      {people ? (
        <>
          <span className="sr-only">{t("watchedBy.label")}: </span>
          {people}
        </>
      ) : (
        t("watchedBy.nobody")
      )}
    </span>
  );
}

type TitleWatchedByData = {
  watchHistoryStatus: WatchHistoryStatus;
  title?: {
    id: string;
    watchedBy?: (TitleWatchedBy & { episodes: EpisodeWatchedBy[] }) | null;
  } | null;
};

const TitleWatchedByContext = React.createContext<{
  status: WatchHistoryStatus;
  title: TitleWatchedBy | null;
  episodes: EpisodeWatchedBy[];
  episodeById: Map<string, EpisodeWatchedBy>;
} | null>(null);

/**
 * Reads who watched the open title once, for its summary, seasons and
 * episodes. `sizeBytes` changes with the files the counts are about.
 */
export function TitleWatchedByProvider({
  titleId,
  sizeBytes,
  children,
}: {
  titleId: string;
  sizeBytes?: number | null;
  children: React.ReactNode;
}) {
  const allowed = canSeeWatchHistory(useSessionUser());
  const [{ data }, reload] = useQuery<TitleWatchedByData>({
    query: titleWatchedByQuery,
    variables: { id: titleId },
    pause: !allowed,
    requestPolicy: "network-only",
  });
  const readSizeBytes = React.useRef(sizeBytes);
  React.useEffect(() => {
    if (!allowed || readSizeBytes.current === sizeBytes) return;
    readSizeBytes.current = sizeBytes;
    reload();
  }, [allowed, reload, sizeBytes]);
  // The previous title's answer stays in `data` until this one's arrives.
  const current = allowed && data?.title?.id === titleId ? data : null;
  const value = React.useMemo(() => {
    if (!current) return null;
    const watchedBy = current.title?.watchedBy ?? null;
    const episodes = watchedBy?.episodes ?? [];
    return {
      status: current.watchHistoryStatus,
      title: watchedBy,
      episodes,
      episodeById: new Map(
        episodes.map((episode) => [episode.episodeId, episode]),
      ),
    };
  }, [current]);
  return (
    <TitleWatchedByContext.Provider value={value}>
      {children}
    </TitleWatchedByContext.Provider>
  );
}

/** Who watched the open title and when the history was read. */
export function TitleWatchedBySummary({ className }: { className?: string }) {
  const t = useTranslate();
  const dateTimeFormat = useUiDateTimeFormat();
  const context = React.useContext(TitleWatchedByContext);
  if (!context || context.status.state === "NO_SERVER") return null;
  const { status, title } = context;
  if (title?.episodeCount === 0) return null;
  return (
    <div
      id="title-watched-by"
      className={cn(
        "flex flex-wrap items-baseline gap-x-3 gap-y-1 text-[12px] text-[var(--scry-body)]",
        className,
      )}
    >
      {title ? (
        <>
          <span className="font-semibold">
            {t(
              title.watchers.length === 0
                ? "watchedBy.nobody"
                : "watchedBy.label",
            )}
          </span>
          {title.watchers.map((watcher) => (
            <span key={watcher.account.id} className="tabular-nums">
              {watchAccountName(t, watcher.account)} {watcher.watchedEpisodes}/
              {title.episodeCount}
              {watcher.lastWatchedAt ? (
                <span className="text-[var(--scry-faint2)]">
                  {" · "}
                  {t("watchedBy.last", {
                    time: formatUiDateTime(
                      watcher.lastWatchedAt,
                      dateTimeFormat,
                    ),
                  })}
                </span>
              ) : null}
            </span>
          ))}
          <span className="text-[var(--scry-faint2)]">
            {t("watchedBy.asOf", {
              time: formatUiDateTime(status.asOf, dateTimeFormat),
            })}
            {" · "}
            {t("watchedBy.counted")}
          </span>
        </>
      ) : (
        <span>{t("watchedBy.notRead")}</span>
      )}
    </div>
  );
}

export function SeasonWatchedByLine({
  collectionId,
}: {
  collectionId: string;
}) {
  const context = React.useContext(TitleWatchedByContext);
  return context?.title ? (
    <WatchedByLine
      watchedBy={seasonWatchedBy(context.episodes, collectionId)}
    />
  ) : null;
}

/**
 * Marks a watched episode, and says when its file is gone; the names are in a
 * tooltip, or beside it on a card.
 */
export function EpisodeWatchedByMark({
  episodeId,
  showNames = false,
}: {
  episodeId: string;
  showNames?: boolean;
}) {
  const t = useTranslate();
  const dateTimeFormat = useUiDateTimeFormat();
  const episode = React.useContext(TitleWatchedByContext)?.episodeById.get(
    episodeId,
  );
  if (!episode?.watchers.length) return null;
  const { watchers, onDisk } = episode;
  const names = watchers
    .map((watcher) => watchAccountName(t, watcher.account))
    .join(", ");
  const icon = (
    <UserCheck
      aria-hidden="true"
      className={cn(
        "size-3.5 shrink-0",
        onDisk
          ? "text-[var(--scry-success-text-soft)]"
          : "text-[var(--scry-faint)]",
      )}
    />
  );
  if (showNames) {
    return (
      <span className="inline-flex min-w-0 items-center gap-1">
        {icon}
        <span className="sr-only">{t("watchedBy.label")}: </span>
        <span className="min-w-0 truncate">{names}</span>
        {onDisk ? null : <span>· {t("watchedBy.fileGone")}</span>}
      </span>
    );
  }
  return (
    <ActionTooltip
      wrapperTabIndex={0}
      wrapperLabel={`${t("watchedBy.label")}: ${names}${onDisk ? "" : ` · ${t("watchedBy.fileGone")}`}`}
      wrapperClassName="shrink-0 items-center gap-0.5 rounded text-[10px] tabular-nums text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--scry-focus)]"
      content={
        <>
          {watchers.map((watcher) => (
            <div key={watcher.account.id}>
              {watchAccountName(t, watcher.account)}
              {watcher.lastWatchedAt
                ? ` · ${formatUiDateTime(watcher.lastWatchedAt, dateTimeFormat)}`
                : null}
            </div>
          ))}
          {onDisk ? null : <div>{t("watchedBy.fileGone")}</div>}
        </>
      }
    >
      <>
        {icon}
        {watchers.length > 1 ? watchers.length : null}
      </>
    </ActionTooltip>
  );
}
