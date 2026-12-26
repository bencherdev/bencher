// Needed for binary
#[cfg(feature = "plus")]
use api_checkout as _;
use bencher_config as _;
use bencher_json as _;
use bencher_logger as _;
#[cfg(feature = "otel")]
use bencher_otel as _;
#[cfg(any(feature = "plus", feature = "otel"))]
use bencher_otel_provider as _;
use futures_concurrency as _;
use futures_util as _;
use rustls as _;
#[cfg(feature = "sentry")]
use sentry as _;
use serde_json as _;
use slog as _;
use thiserror as _;
// Needed for distroless builds
use libsqlite3_sys as _;
// Needed for the binary's SIGTERM to Litestream
#[cfg(all(feature = "plus", unix))]
use nix as _;
// Needed for the binary's tests
#[cfg(test)]
use tempfile as _;

use std::time::Duration;

use tokio::runtime::{Builder, Runtime};

pub mod api;

pub use api_server::{SPEC, SPEC_STR};

#[cfg(not(tokio_unstable))]
compile_error!("`tokio_unstable` required for `enable_eager_driver_handoff`");

/// The fewest worker threads of the server, so work that holds one of them, as a long write does,
/// leaves another to answer requests and to hear the stop, on 1 CPU too.
const MIN_WORKERS: usize = 2;

/// How long the end of the server waits for a thread that still works, so a short step in progress, as
/// the write of a file, ends before the process does.
const THREADS_STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// Run the server's future on a runtime of its own. Work that still holds a thread after it, as a long
/// write does, ends with the process.
pub fn block_on<F: Future>(server: F) -> std::io::Result<F::Output> {
    let runtime = runtime()?;
    let output = runtime.block_on(server);
    runtime.shutdown_timeout(THREADS_STOP_TIMEOUT);
    Ok(output)
}

fn runtime() -> std::io::Result<Runtime> {
    let mut builder = Builder::new_multi_thread();
    builder
        .enable_all()
        // A worker that held the I/O driver wakes a parked worker before it polls a task, so one
        // handler that blocks its thread cannot leave the listener and every other socket unpolled.
        // https://docs.rs/tokio/latest/tokio/runtime/struct.Builder.html#method.enable_eager_driver_handoff
        .enable_eager_driver_handoff();
    let runtime = builder.build()?;
    if runtime.metrics().num_workers() >= MIN_WORKERS {
        return Ok(runtime);
    }
    builder.worker_threads(MIN_WORKERS).build()
}
