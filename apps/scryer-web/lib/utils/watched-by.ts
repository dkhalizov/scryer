import type { CombinedError } from "urql";

export type WatchAccount = { id: string; name?: string | null };

export type TitleWatchedBy = {
  episodesOnDisk: number;
  watchers: {
    account: WatchAccount;
    watchedEpisodes: number;
    lastWatchedAt?: string | null;
  }[];
};

export type EpisodeWatchers = {
  account: WatchAccount;
  lastWatchedAt?: string | null;
}[];

export type EpisodeWatchedBy = {
  episodeId: string;
  collectionId: string;
  watchers: EpisodeWatchers;
};

export type WatchHistoryStatus = {
  state: "NO_SERVER" | "NOT_READ" | "READ";
  asOf?: string | null;
  accounts?: WatchAccount[];
};

/** Counts one season the way the server counts the title. */
export function seasonWatchedBy(
  episodes: readonly EpisodeWatchedBy[],
  collectionId: string,
): TitleWatchedBy {
  const onDisk = episodes.filter(
    (episode) => episode.collectionId === collectionId,
  );
  const watchers = new Map<string, TitleWatchedBy["watchers"][number]>();
  for (const { account } of onDisk.flatMap((episode) => episode.watchers)) {
    const watcher = watchers.get(account.id) ?? { account, watchedEpisodes: 0 };
    watcher.watchedEpisodes += 1;
    watchers.set(account.id, watcher);
  }
  return {
    episodesOnDisk: onDisk.length,
    watchers: [...watchers.values()].sort(
      (a, b) => b.watchedEpisodes - a.watchedEpisodes,
    ),
  };
}

/** A server that gave no name leaves the end of the id to tell accounts apart. */
export function watchAccountName(
  t: (key: string, values?: Record<string, string>) => string,
  account: WatchAccount,
): string {
  return account.name || t("watchedBy.account", { id: account.id.slice(-4) });
}

/** Who watched a title is an extra, so losing it must not cost the list. */
export function failedOnlyOnWatchedBy({
  networkError,
  graphQLErrors,
}: Pick<CombinedError, "networkError" | "graphQLErrors">): boolean {
  return (
    !networkError &&
    graphQLErrors.length > 0 &&
    graphQLErrors.every((error) => error.path?.at(-1) === "watchedBy")
  );
}
