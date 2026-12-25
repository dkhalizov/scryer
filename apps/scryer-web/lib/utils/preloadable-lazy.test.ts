import assert from "node:assert/strict";
import test from "node:test";
import { createElement, Suspense } from "react";
import { renderToString } from "react-dom/server";

import {
  isPreloadingAhead,
  preloadableLazy,
  preloadAhead,
} from "./preloadable-lazy.ts";

const render = (view: ReturnType<typeof preloadableLazy>) =>
  renderToString(
    createElement(Suspense, { fallback: "loading" }, createElement(view)),
  );

test("a chunk that has arrived renders without the fallback", async () => {
  let imports = 0;
  const load = async () => {
    imports += 1;
    return { default: () => "page" };
  };

  assert.match(render(preloadableLazy(load)), /loading/);

  const view = preloadableLazy(load);
  view.preload();
  await new Promise(setImmediate);
  assert.doesNotMatch(render(view), /loading/);
  assert.match(render(view), /page/);
  assert.equal(imports, 2, "the render reuses the preloaded module");
});

test("a failed preload leaves the render to import again", async () => {
  let imports = 0;
  const view = preloadableLazy(async () => {
    imports += 1;
    if (imports === 1) throw new Error("offline");
    return { default: () => "page" };
  });
  view.preload();
  await new Promise(setImmediate);
  assert.match(render(view), /loading/);
  assert.equal(imports, 2);
});

test("a page fetched ahead says so while it can still fail", async () => {
  let aheadAtFailure = false;
  const view = preloadableLazy(async () => {
    aheadAtFailure = isPreloadingAhead();
    if (aheadAtFailure) throw new Error("offline");
    return { default: () => "page" };
  });
  await preloadAhead([view]);
  assert.equal(aheadAtFailure, true);
  assert.equal(isPreloadingAhead(), false, "a failure ends it as well");
});
