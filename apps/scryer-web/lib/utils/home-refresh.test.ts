import assert from "node:assert/strict";
import test from "node:test";

import { createPokeRefresh } from "./home-refresh.ts";

function fakeClock() {
  let now = 0;
  let pending: { run: () => void; at: number } | null = null;
  return {
    clock: {
      now: () => now,
      setTimeout: (run: () => void, ms: number) => (pending = { run, at: now + ms }),
      clearTimeout: () => (pending = null),
    },
    advance(ms: number) {
      now += ms;
      if (pending && pending.at <= now) {
        const { run } = pending;
        pending = null;
        run();
      }
    },
  };
}

test("pokes refetch at most once per floor, and an early poke waits for it", () => {
  const time = fakeClock();
  let runs = 0;
  const refresh = createPokeRefresh({ run: () => runs++, floorMs: 15_000, isHidden: () => false, clock: time.clock });

  time.advance(5_000);
  refresh.poke();
  refresh.poke();
  time.advance(9_999);
  assert.equal(runs, 0, "the first load counts: nothing before 15 s");
  time.advance(1);
  assert.equal(runs, 1, "two pokes inside the floor make one refetch");

  time.advance(60_000);
  refresh.poke();
  time.advance(0);
  assert.equal(runs, 2, "a poke after a quiet minute refetches at once");
});

test("a hidden page neither schedules nor runs a refetch", () => {
  const time = fakeClock();
  let hidden = false;
  let runs = 0;
  const refresh = createPokeRefresh({ run: () => runs++, floorMs: 15_000, isHidden: () => hidden, clock: time.clock });

  refresh.poke();
  hidden = true;
  time.advance(15_000);
  assert.equal(runs, 0, "a refetch due while hidden is dropped");
  refresh.poke();
  time.advance(30_000);
  assert.equal(runs, 0);

  hidden = false;
  refresh.poke();
  time.advance(0);
  assert.equal(runs, 1, "the poke on becoming visible catches up");
});
