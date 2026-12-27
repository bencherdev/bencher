use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// How much longer work in progress at shutdown has to finish.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// Run `work` to its end, unless `shutdown` comes first and `work` is still not done
/// [`SHUTDOWN_GRACE`] after it.
pub async fn with_grace<F: Future>(shutdown: &CancellationToken, work: F) -> Option<F::Output> {
    let mut work = std::pin::pin!(work);
    if let Some(output) = shutdown.run_until_cancelled(work.as_mut()).await {
        return Some(output);
    }
    tokio::time::timeout(SHUTDOWN_GRACE, work).await.ok()
}
