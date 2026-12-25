import assert from "node:assert/strict";
import test from "node:test";

import { createSharedSubscribe, type SharedSink } from "./shared-subscribe.ts";

function fakeServer() {
  const opened: { request: string; sink: SharedSink<string>; stopped: boolean }[] = [];
  const subscribe = (request: string, sink: SharedSink<string>) => {
    const stream = { request, sink, stopped: false };
    opened.push(stream);
    return () => {
      stream.stopped = true;
    };
  };
  return { opened, subscribe };
}

function recorder() {
  const seen: string[] = [];
  const sink: SharedSink<string> = {
    next: (value) => seen.push(value),
    error: () => seen.push("error"),
    complete: () => seen.push("complete"),
  };
  return { seen, sink };
}

test("callers of one key share a single server subscription until the last leaves", () => {
  const server = fakeServer();
  const shared = createSharedSubscribe(server.subscribe);
  const a = recorder();
  const b = recorder();

  const leaveA = shared("settingsChanged", "q", a.sink);
  const leaveB = shared("settingsChanged", "q", b.sink);
  assert.equal(server.opened.length, 1);
  assert.equal(shared.isOpen("settingsChanged"), true);

  server.opened[0].sink.next("one");
  assert.deepEqual(a.seen, ["one"]);
  assert.deepEqual(b.seen, ["one"]);

  leaveA();
  assert.equal(server.opened[0].stopped, false, "one caller still listens");
  server.opened[0].sink.next("two");
  assert.deepEqual(a.seen, ["one"]);
  assert.deepEqual(b.seen, ["one", "two"]);

  leaveB();
  assert.equal(server.opened[0].stopped, true);
  assert.equal(shared.isOpen("settingsChanged"), false);

  shared("settingsChanged", "q", recorder().sink);
  assert.equal(server.opened.length, 2, "a new caller after the last left opens a fresh stream");
});

test("different keys stay separate, and an ended stream is not reused", () => {
  const server = fakeServer();
  const shared = createSharedSubscribe(server.subscribe);
  const a = recorder();

  shared("activityEvents", "q1", a.sink);
  shared("settingsChanged", "q2", recorder().sink);
  assert.equal(server.opened.length, 2);

  server.opened[0].sink.error(new Error("gone"));
  assert.deepEqual(a.seen, ["error"]);

  shared("activityEvents", "q1", recorder().sink);
  assert.equal(server.opened.length, 3);
});
