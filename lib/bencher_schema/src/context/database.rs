use std::{path::PathBuf, sync::Arc};

use diesel::r2d2::{ConnectionManager, Pool, PooledConnection};
use dropshot::HttpError;
#[cfg(feature = "test-db")]
use tokio::sync::watch;
use tokio::sync::{Mutex, MutexGuard};

use crate::error::issue_error;

pub type DbConnection = diesel::SqliteConnection;

pub struct Database {
    pub path: PathBuf,
    pub busy_timeout: u32,
    /// The public database connection pool.
    /// Unauthenticated requests should only use this pool.
    pub public_pool: Pool<ConnectionManager<DbConnection>>,
    /// The authenticated database connection pool.
    /// Authenticated requests may use this pool.
    pub auth_pool: Pool<ConnectionManager<DbConnection>>,
    /// The database connection for write operations.
    pub connection: Arc<Mutex<DbConnection>>,
    /// How many calls of [`Self::writer`] have had to wait for their turn, so a test that holds the
    /// writer knows when the requests it sent are queued there.
    #[cfg(feature = "test-db")]
    pub writer_waits: watch::Sender<usize>,
}

impl Database {
    pub fn new(
        path: PathBuf,
        busy_timeout: u32,
        public_pool: Pool<ConnectionManager<DbConnection>>,
        auth_pool: Pool<ConnectionManager<DbConnection>>,
        connection: Arc<Mutex<DbConnection>>,
    ) -> Self {
        Self {
            path,
            busy_timeout,
            public_pool,
            auth_pool,
            connection,
            #[cfg(feature = "test-db")]
            writer_waits: watch::Sender::new(0),
        }
    }

    /// The write connection, in the order it is asked for.
    pub async fn writer(&self) -> MutexGuard<'_, DbConnection> {
        let turn = self.connection.lock();
        #[cfg(feature = "test-db")]
        let turn = self.count_wait(turn);
        turn.await
    }

    /// Counts `turn` in [`Self::writer_waits`] if it has to wait, once it is in the queue.
    #[cfg(feature = "test-db")]
    async fn count_wait<F>(&self, turn: F) -> F::Output
    where
        F: Future,
    {
        let mut turn = std::pin::pin!(turn);
        let mut counted = false;
        std::future::poll_fn(|cx| {
            let polled = turn.as_mut().poll(cx);
            if polled.is_pending() && !counted {
                counted = true;
                self.writer_waits.send_modify(|waits| *waits += 1);
            }
            polled
        })
        .await
    }

    pub async fn get_public_conn(
        &self,
    ) -> Result<PooledConnection<ConnectionManager<DbConnection>>, HttpError> {
        if let Some(conn) = self.public_pool.try_get() {
            Ok(conn)
        } else {
            Self::get_conn(self.public_pool.clone()).await
        }
    }

    pub async fn get_auth_conn(
        &self,
    ) -> Result<PooledConnection<ConnectionManager<DbConnection>>, HttpError> {
        if let Some(conn) = self.public_pool.try_get() {
            Ok(conn)
        } else if let Some(conn) = self.auth_pool.try_get() {
            Ok(conn)
        } else {
            Self::get_conn(self.auth_pool.clone()).await
        }
    }

    async fn get_conn(
        pool: Pool<ConnectionManager<DbConnection>>,
    ) -> Result<PooledConnection<ConnectionManager<DbConnection>>, HttpError> {
        tokio::task::spawn_blocking(move || {
            pool.get().map_err(|e| {
                issue_error(
                    "Failed to get database connection from pool",
                    "Failed to get a database connection from pool:",
                    e,
                )
            })
        })
        .await
        .map_err(|e| {
            issue_error(
                "Failed to join database connection task from pool",
                "Failed to join the database connection task from pool:",
                e,
            )
        })?
    }
}
