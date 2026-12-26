import assert from "node:assert/strict";
import test from "node:test";
import { GraphQLError } from "graphql";

import {
  failedOnlyOnWatchedBy,
  seasonWatchedBy,
  watchAccountName,
} from "./watched-by.ts";

const ada = { id: "100001", name: "Ada" };
const ben = { id: "100002", name: null };

test("a season counts its own episodes and each person once per episode", () => {
  const episodes = [
    {
      episodeId: "e1",
      collectionId: "s1",
      onDisk: true,
      watchers: [{ account: ada }, { account: ben }],
    },
    {
      episodeId: "e2",
      collectionId: "s1",
      onDisk: false,
      watchers: [{ account: ben }],
    },
    { episodeId: "e3", collectionId: "s1", onDisk: true, watchers: [] },
    {
      episodeId: "e4",
      collectionId: "s2",
      onDisk: true,
      watchers: [{ account: ada }],
    },
  ];
  assert.deepEqual(seasonWatchedBy(episodes, "s1"), {
    episodeCount: 3,
    watchers: [
      { account: ben, watchedEpisodes: 2 },
      { account: ada, watchedEpisodes: 1 },
    ],
  });
  assert.equal(seasonWatchedBy(episodes, "s9").episodeCount, 0);
});

test("an account without a name keeps a label of its own", () => {
  const t = (key: string, values?: Record<string, string>) =>
    `${key}:${values?.id}`;
  assert.equal(watchAccountName(t, ada), "Ada");
  assert.equal(watchAccountName(t, ben), "watchedBy.account:0002");
});

test("only a watchedBy failure leaves the list usable", () => {
  const at = (...path: (string | number)[]) =>
    new GraphQLError("failed", { path });
  const watched = at("titles", "items", 0, "watchedBy");
  const only = (graphQLErrors: GraphQLError[], networkError?: Error) =>
    failedOnlyOnWatchedBy({ graphQLErrors, networkError });
  assert.equal(only([watched, watched]), true);
  assert.equal(only([watched, at("titles")]), false);
  assert.equal(only([]), false);
  assert.equal(only([watched], new Error("offline")), false);
});
