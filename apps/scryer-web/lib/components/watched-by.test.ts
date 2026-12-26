import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createElement, type ComponentType, type Context } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

import type { Translate } from "@/components/root/types";

type Fixture = { data: unknown; permissions: string[]; paused?: boolean };

test("who watched what is shown to administrators, and only after a read", async () => {
  const root = fileURLToPath(new URL("../..", import.meta.url));
  const fixture: Fixture = { data: null, permissions: [] };
  Object.assign(globalThis, { watchedByFixture: fixture });
  const stubs: Record<string, string> = {
    urql: `export function useQuery(options) {
      const fixture = globalThis.watchedByFixture;
      fixture.paused = options.pause;
      return [{ data: fixture.data }, () => {}];
    }`,
    "/lib/hooks/use-auth": `export const useSessionUser = () => ({
      appPermissions: globalThis.watchedByFixture.permissions,
    });`,
    "/lib/context/ui-settings-context": `export const useUiDateTimeFormat = () => "ISO24H";`,
  };
  const server = await createServer({
    root,
    configFile: false,
    server: { middlewareMode: true, watch: null, hmr: false, ws: false },
    appType: "custom",
    ssr: { noExternal: ["urql"] },
    optimizeDeps: { noDiscovery: true, include: [] },
    logLevel: "silent",
    resolve: { alias: { "@": root } },
    plugins: [
      {
        name: "watched-by-fixture",
        enforce: "pre",
        resolveId(id) {
          const stub = Object.keys(stubs).find(
            (name) => id === name || id.endsWith(name),
          );
          if (stub) return `\0watched-by:${stub}`;
        },
        load(id) {
          return stubs[id.replace("\0watched-by:", "")];
        },
      },
    ],
  });
  try {
    const view = await server.ssrLoadModule(
      "/components/common/watched-by.tsx",
    );
    const { TranslateContext } = (await server.ssrLoadModule(
      "/lib/context/translate-context.tsx",
    )) as { TranslateContext: Context<Translate | null> };
    const Provider = view.TitleWatchedByProvider as ComponentType<{
      titleId: string;
      children: React.ReactNode;
    }>;
    const render = (titleId = "title") =>
      renderToStaticMarkup(
        createElement(
          TranslateContext.Provider,
          { value: (key) => key },
          createElement(
            Provider,
            { titleId, children: null },
            createElement(view.TitleWatchedBySummary),
            createElement(view.SeasonWatchedByLine, { collectionId: "s1" }),
            createElement(view.EpisodeWatchedByMark, { episodeId: "e1" }),
          ),
        ),
      );
    const account = { id: "100001", name: "Ada" };
    const read = {
      watchHistoryStatus: { state: "READ", asOf: "2026-01-03T00:00:00Z" },
      title: {
        id: "title",
        watchedBy: {
          episodeCount: 2,
          watchers: [{ account, watchedEpisodes: 1, lastWatchedAt: null }],
          episodes: [
            {
              episodeId: "e1",
              collectionId: "s1",
              onDisk: true,
              watchers: [{ account }],
            },
            { episodeId: "e2", collectionId: "s1", onDisk: true, watchers: [] },
          ],
        },
      },
    };

    fixture.data = read;
    assert.equal(render(), "", "a viewer sees nothing, even from a cache");
    assert.equal(fixture.paused, true);

    fixture.permissions = ["MANAGE_SYSTEM_SETTINGS"];
    const shown = render();
    assert.equal(fixture.paused, false);
    assert.match(shown, /Ada 1\/2.*watchedBy\.asOf · watchedBy\.counted/s);
    assert.match(shown, /title="watchedBy\.label: Ada 1\/2 · watchedBy\.counted"/);
    assert.match(shown, /data-ui="watched-by"[^>]*>.*Ada 1\/2/s);
    assert.match(shown, /tabindex="0"[^>]*aria-label="watchedBy\.label: Ada"/);
    assert.equal(render("next-title"), "", "the previous title's answer");
    assert.doesNotMatch(shown, /watchedBy\.fileGone/);
    read.title.watchedBy.episodes[0].onDisk = false;
    assert.match(
      render(),
      /aria-label="watchedBy\.label: Ada · watchedBy\.fileGone"/,
    );

    fixture.data = {
      watchHistoryStatus: { state: "NOT_READ", asOf: null },
      title: { id: "title", watchedBy: null },
    };
    assert.match(render(), /watchedBy\.notRead/);
    assert.doesNotMatch(render(), /watchedBy\.counted/);
    assert.doesNotMatch(render(), /watchedBy\.nobody/);

    fixture.data = {
      ...read,
      title: {
        id: "title",
        watchedBy: { episodeCount: 2, watchers: [], episodes: [] },
      },
    };
    assert.match(render(), /watchedBy\.nobody/);

    fixture.data = {
      watchHistoryStatus: { state: "NO_SERVER", asOf: null },
      title: { id: "title", watchedBy: null },
    };
    assert.equal(render(), "");
  } finally {
    await server.close();
  }
});
