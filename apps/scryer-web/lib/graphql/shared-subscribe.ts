// P94: several hooks open the same event stream on one page (settingsChanged
// three times on every page, activityEvents four times on a title page), and
// the server runs each copy separately. This shares one server subscription
// per key among its callers.
//
// Only for event streams that send nothing when they start: a caller that
// joins a running stream sees later events only, never a start-up snapshot
// (so not jobRunEvents, which starts with the active runs).

export type SharedSink<T> = {
  next: (value: T) => void;
  error: (error: unknown) => void;
  complete: () => void;
};

export type Subscribe<R, T> = (request: R, sink: SharedSink<T>) => () => void;

export function createSharedSubscribe<R, T>(subscribe: Subscribe<R, T>) {
  const streams = new Map<string, { sinks: Set<SharedSink<T>>; stop: () => void }>();

  const join = (key: string, request: R, sink: SharedSink<T>): (() => void) => {
    let stream = streams.get(key);
    if (!stream) {
      const sinks = new Set<SharedSink<T>>();
      const created = { sinks, stop: () => {} };
      streams.set(key, created);
      const end = () => {
        if (streams.get(key) === created) streams.delete(key);
      };
      created.stop = subscribe(request, {
        next: (value) => sinks.forEach((each) => each.next(value)),
        error: (error) => {
          end();
          sinks.forEach((each) => each.error(error));
        },
        complete: () => {
          end();
          sinks.forEach((each) => each.complete());
        },
      });
      stream = created;
    }
    const joined = stream;
    joined.sinks.add(sink);
    return () => {
      if (!joined.sinks.delete(sink) || joined.sinks.size > 0) return;
      if (streams.get(key) === joined) streams.delete(key);
      joined.stop();
    };
  };
  return Object.assign(join, {
    /** Whether a caller of `key` would join a running stream. */
    isOpen: (key: string) => streams.has(key),
  });
}
