// P94: Home refetches a list when it is poked instead of on a fixed timer.
// Pokes come from what changes the list (download queue revisions, import
// events, the event feed's catch-up runs); a poke refetches at most once per
// floor, so the worst case is the old polling rate.

type Clock = {
  now: () => number;
  setTimeout: (run: () => void, ms: number) => unknown;
  clearTimeout: (handle: unknown) => void;
};

const realClock: Clock = {
  now: () => Date.now(),
  setTimeout: (run, ms) => setTimeout(run, ms),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/**
 * Runs `run` when poked, no sooner than `floorMs` after the previous run (or
 * after creation, which stands for the first load). Pokes that land while a
 * run is waiting join it. Nothing runs while `isHidden()`; the caller pokes
 * again when the page becomes visible.
 */
export function createPokeRefresh({
  run,
  floorMs,
  isHidden,
  clock = realClock,
}: {
  run: () => void;
  floorMs: number;
  isHidden: () => boolean;
  clock?: Clock;
}) {
  let last = clock.now();
  let timer: unknown = null;
  const fire = () => {
    timer = null;
    if (isHidden()) return;
    last = clock.now();
    run();
  };
  return {
    poke() {
      if (timer !== null || isHidden()) return;
      timer = clock.setTimeout(fire, Math.max(0, last + floorMs - clock.now()));
    },
    stop() {
      if (timer !== null) clock.clearTimeout(timer);
      timer = null;
    },
  };
}
