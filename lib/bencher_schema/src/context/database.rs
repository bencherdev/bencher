use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::PathBuf,
    sync::Arc,
};

#[cfg(feature = "plus")]
use diesel::{connection::SimpleConnection as _, result::QueryResult};
use diesel::{
    connection::{AnsiTransactionManager, TransactionManager as _},
    r2d2::{ConnectionManager, Pool, PooledConnection, R2D2Connection as _},
};
use dropshot::HttpError;
#[cfg(feature = "test-db")]
use tokio::sync::watch;
use tokio::sync::{Mutex, MutexGuard};

#[cfg(feature = "plus")]
use crate::error::is_database_locked;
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

    /// Run `write` on the write connection, unless that would wait: it is skipped while another write
    /// has the connection, and given up once another process has the database's write lock. Only for a
    /// write that nobody misses.
    #[cfg(feature = "plus")]
    pub fn try_write<F>(&self, write: F) -> QueryResult<()>
    where
        F: FnOnce(&mut DbConnection) -> QueryResult<()>,
    {
        let Ok(mut conn) = self.connection.try_lock() else {
            return Ok(());
        };
        let conn = Impatient::new(&mut conn, self.busy_timeout)?;
        write(conn.0).or_else(|error| {
            if is_database_locked(&error) {
                Ok(())
            } else {
                Err(error)
            }
        })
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

/// A connection that waits for no lock until this is dropped, and then for `busy_timeout`
/// milliseconds again, also after a panic.
#[cfg(feature = "plus")]
struct Impatient<'c>(&'c mut DbConnection, u32);

#[cfg(feature = "plus")]
impl<'c> Impatient<'c> {
    fn new(conn: &'c mut DbConnection, busy_timeout: u32) -> QueryResult<Self> {
        set_busy_timeout(conn, 0)?;
        Ok(Self(conn, busy_timeout))
    }
}

#[cfg(feature = "plus")]
impl Drop for Impatient<'_> {
    fn drop(&mut self) {
        let Self(conn, busy_timeout) = self;
        if let Err(error) = set_busy_timeout(conn, *busy_timeout) {
            let _err = issue_error(
                "Failed to restore the busy timeout",
                "Failed to restore the writer's busy timeout:",
                error,
            );
        }
    }
}

#[cfg(feature = "plus")]
fn set_busy_timeout(conn: &mut DbConnection, busy_timeout: u32) -> QueryResult<()> {
    conn.batch_execute(&format!("PRAGMA busy_timeout = {busy_timeout}"))
}

/// Run `write` in an immediate transaction on the writer connection.
///
/// Diesel ends a transaction only when its closure returns. Here a panic rolls it back too, before
/// the lock on the writer is released, or every later write would join a transaction that nothing
/// commits.
pub fn immediate_transaction<T, E, F>(conn: &mut DbConnection, write: F) -> Result<T, E>
where
    F: FnOnce(&mut DbConnection) -> Result<T, E>,
    E: From<diesel::result::Error>,
{
    catch_unwind(AssertUnwindSafe(|| conn.immediate_transaction(write))).unwrap_or_else(|panic| {
        // Each rollback ends 1 level, the savepoints first.
        while conn.is_broken() {
            if AnsiTransactionManager::rollback_transaction(conn).is_err() {
                break;
            }
        }
        resume_unwind(panic)
    })
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    use diesel::{Connection as _, QueryResult, connection::SimpleConnection as _};

    use super::immediate_transaction;
    use crate::test_util::setup_test_db;

    /// Kills: a panic that leaves the transaction, or a savepoint in it, open on the writer, so the
    /// next write cannot begin its own.
    #[test]
    fn a_write_that_panics_is_rolled_back() {
        let mut conn = setup_test_db();
        conn.batch_execute("CREATE TABLE written (value INTEGER UNIQUE)")
            .unwrap();

        catch_unwind(AssertUnwindSafe(|| {
            immediate_transaction(&mut conn, |conn| {
                conn.batch_execute("INSERT INTO written VALUES (1)")?;
                conn.transaction(|conn| -> QueryResult<()> {
                    conn.batch_execute("INSERT INTO written VALUES (2)")?;
                    resume_unwind(Box::new("injected panic"))
                })
            })
        }))
        .unwrap_err();

        immediate_transaction(&mut conn, |conn| {
            conn.batch_execute("INSERT INTO written VALUES (1), (2)")
        })
        .unwrap();
    }
}
