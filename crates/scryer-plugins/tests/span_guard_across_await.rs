//! A span guard held across an await poisons the worker thread that entered it.
//!
//! Gate 7 aborted one Scryer process with
//!
//! ```text
//! thread 'tokio-rt-worker' panicked at tracing-subscriber-0.3.23/src/registry/sharded.rs:317:9:
//! assertion `left != right` failed: tried to clone a span (Id(1924145348616)) that already closed
//! ```
//!
//! six seconds after the download-client component ran, on unrelated code. The
//! mechanism is the `Entered` guard the component hosts held across their
//! awaits:
//!
//! 1. `Span::enter()` pushes the raw `Id` onto the *entering* thread's
//!    thread-local `SpanStack` (`sharded.rs`, `Registry::enter`).
//! 2. The task awaits. The guard lives in the future's state, so nothing exits.
//! 3. Tokio's work-stealing resumes the task on another worker. The guard drops
//!    there, and `exit` pops a stack the id was never pushed onto —
//!    `SpanStack::pop` returns `false` *silently* (`registry/stack.rs`).
//!    The first thread keeps the id forever.
//! 4. The span closes; its refcount reaches zero, but the slab slot is not yet
//!    reused.
//! 5. Any later *contextual* span created on the first thread resolves its
//!    parent through `current_span()`, finds the stale id, and calls
//!    `clone_span` on a span whose refcount is already zero. That is the
//!    assertion above.
//!
//! In tracing 0.1 only `EnteredSpan` carries `PhantomNotSend`; the `Entered`
//! returned by `Span::enter()` is `Send`, so nothing stops the future from
//! crossing threads and nothing warns at compile time.
//!
//! This test holds the component hosts to the construction that cannot exhibit it.

/// The four component hosts must not reintroduce the guard.
///
/// `Entered` is `Send` in tracing 0.1 and clippy dropped `await_holding_span_guard`,
/// so nothing else in the toolchain will catch a relapse.
#[test]
fn the_component_hosts_instrument_their_futures_instead_of_entering_a_guard() {
    const HOSTS: [&str; 4] = [
        "archive_component_host.rs",
        "download_client_component_host.rs",
        "notification_component_host.rs",
        "subtitle_component_host.rs",
    ];

    let host_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("wasmtime_host");

    let mut offenders = Vec::new();
    for host in HOSTS {
        let path = host_dir.join(host);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
        for (index, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.contains(".enter()") && !line.starts_with("//") && !line.starts_with("///") {
                offenders.push(format!("{host}:{}: {line}", index + 1));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "a component host entered a span guard instead of instrumenting its future, which \
         poisons the polling thread when the task migrates:\n  {}",
        offenders.join("\n  "),
    );
}
