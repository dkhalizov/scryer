import { lazy } from "react";

/**
 * `React.lazy` whose chunk can be fetched ahead with `preload()`. A chunk that
 * has arrived renders at once. Plain `lazy` still suspends on its first render
 * then, and React keeps the fallback it shows for that up for 300 ms.
 */
export function preloadableLazy<
  Module extends Awaited<ReturnType<Parameters<typeof lazy>[0]>>,
>(load: () => Promise<Module>) {
  let loaded: Module | null = null;
  const fetchChunk = async () => (loaded = await load());
  const Component = lazy<Module["default"]>(() => {
    const ready = loaded;
    if (!ready) return fetchChunk();
    // React reads a module handed over synchronously without suspending.
    return {
      then: (resolve: (module: Module) => void) => resolve(ready),
    } as unknown as Promise<Module>;
  });
  return Object.assign(Component, {
    /** A failed fetch is left to the render, which imports the chunk again. */
    preload(onLoaded?: (module: Module) => void): Promise<void> {
      return fetchChunk()
        .then(onLoaded)
        .catch(() => undefined);
    },
  });
}

let runningAhead = 0;

/** Whether pages nobody has opened yet are being fetched. */
export const isPreloadingAhead = () => runningAhead > 0;

/** Fetches pages nobody has opened yet, once the opened one is done. */
export async function preloadAhead(
  views: readonly { preload(): Promise<void> }[],
) {
  runningAhead += 1;
  await Promise.all(views.map((view) => view.preload()));
  runningAhead -= 1;
}
