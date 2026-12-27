//! Single blocking SQLite worker thread with a bounded request queue.

use crate::bootstrap::{DEFAULT_TIMEZONE, LocalBootstrap, ensure_local_owner_and_home};
use crate::error::StorageError;
use crate::paths::{XdgPaths, prepare_private_db_file};
use crate::queries::{AuthorizedChannel, list_authorized_channels};
use crate::schema::{
    MIGRATIONS, apply_migrations, busy_timeout_ms, check_sqlite_capabilities, configure_connection,
    foreign_keys_enabled, journal_mode, schema_version,
};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::mpsc as blocking;
use std::thread::{self, JoinHandle};
use tokio::sync::{mpsc, oneshot};
use tuya_domain::{HomeId, UserId};

/// Default upper bound on queued database requests.
pub const DEFAULT_QUEUE_CAPACITY: usize = 64;

type WorkerOp<S> = Box<dyn FnOnce(&mut S) + Send>;

/// Handle owning a single dedicated SQLite worker thread and bounded queue.
pub struct DbWorker<S = Connection> {
    sender: Option<mpsc::Sender<WorkerOp<S>>>,
    join: Option<JoinHandle<()>>,
    queue_capacity: usize,
    db_path: PathBuf,
    initial_bootstrap: LocalBootstrap,
}

impl DbWorker {
    /// Open or create the database inside the user's private XDG directories.
    pub fn open_xdg(paths: &XdgPaths, timezone: &str) -> Result<Self, StorageError> {
        paths.ensure_private_dirs()?;
        Self::open_at(&paths.db_path, timezone, DEFAULT_QUEUE_CAPACITY)
    }

    /// Open or create a file-backed database at `db_path` with a bounded queue.
    pub fn open_at(
        db_path: &Path,
        timezone: &str,
        queue_capacity: usize,
    ) -> Result<Self, StorageError> {
        Self::open_with(db_path, timezone, queue_capacity, |conn, _| Ok(conn))
    }

    pub fn bootstrap(&self, timezone: impl Into<String>) -> Result<LocalBootstrap, StorageError> {
        let timezone = timezone.into();
        self.call(move |conn| ensure_local_owner_and_home(conn, &timezone))
    }

    pub fn authorized_channels(
        &self,
        home_id: HomeId,
        user_id: UserId,
        now_ms: i64,
    ) -> Result<Vec<AuthorizedChannel>, StorageError> {
        self.call(move |conn| list_authorized_channels(conn, &home_id, &user_id, now_ms))
    }

    pub fn schema_version(&self) -> Result<u32, StorageError> {
        self.call(|conn| schema_version(conn))
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        self.call(|conn| journal_mode(conn))
    }

    pub fn foreign_keys_enabled(&self) -> Result<bool, StorageError> {
        self.call(|conn| foreign_keys_enabled(conn))
    }

    pub fn busy_timeout_ms(&self) -> Result<i64, StorageError> {
        self.call(|conn| busy_timeout_ms(conn))
    }

    fn call<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let (reply, rx) = blocking::sync_channel(1);
        let sender = self.sender.as_ref().ok_or(StorageError::WorkerStopped)?;
        enqueue(
            sender,
            Box::new(move |conn| {
                let _ = reply.send(op(conn));
            }),
            self.queue_capacity,
        )?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }
}

impl<S: 'static> DbWorker<S> {
    /// Construct connection-owned application state on the same dedicated thread as SQLite.
    pub fn open_with(
        db_path: &Path,
        timezone: &str,
        queue_capacity: usize,
        build: impl FnOnce(Connection, &LocalBootstrap) -> Result<S, StorageError> + Send + 'static,
    ) -> Result<Self, StorageError> {
        if queue_capacity == 0 {
            return Err(StorageError::Invariant {
                message: "worker queue capacity must be greater than 0".to_owned(),
            });
        }
        prepare_private_db_file(db_path)?;

        let (tx, mut rx) = mpsc::channel::<WorkerOp<S>>(queue_capacity);
        let (ready_tx, ready_rx) =
            blocking::sync_channel::<Result<LocalBootstrap, StorageError>>(1);
        let thread_path = db_path.to_path_buf();
        let tz = if timezone.trim().is_empty() {
            DEFAULT_TIMEZONE.to_owned()
        } else {
            timezone.to_owned()
        };

        let join = thread::Builder::new()
            .name("tuyad-db".to_owned())
            .spawn(move || {
                let initialized = init_connection(&thread_path, &tz)
                    .and_then(|(conn, boot)| build(conn, &boot).map(|state| (state, boot)));
                let mut state = match initialized {
                    Ok((conn, bootstrap)) => {
                        let _ = ready_tx.send(Ok(bootstrap));
                        conn
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                while let Some(op) = rx.blocking_recv() {
                    op(&mut state);
                }
            })?;

        let initial_bootstrap = match ready_rx.recv() {
            Ok(Ok(boot)) => boot,
            Ok(Err(err)) => {
                drop(tx);
                let _ = join.join();
                return Err(err);
            }
            Err(_) => {
                let _ = join.join();
                return Err(StorageError::WorkerStopped);
            }
        };

        Ok(Self {
            sender: Some(tx),
            join: Some(join),
            queue_capacity,
            db_path: db_path.to_path_buf(),
            initial_bootstrap,
        })
    }

    /// Number of queued operations, excluding the one currently running.
    pub fn queue_depth(&self) -> usize {
        self.sender
            .as_ref()
            .map_or(0, |sender| self.queue_capacity - sender.capacity())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn initial_bootstrap(&self) -> &LocalBootstrap {
        &self.initial_bootstrap
    }

    /// Apply backpressure without blocking an executor. Once queued, a transaction runs
    /// to completion even if its client disconnects before receiving the reply.
    pub async fn execute<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut S) -> T + Send + 'static,
    ) -> Result<T, StorageError> {
        let sender = self.sender.as_ref().ok_or(StorageError::WorkerStopped)?;
        let (reply, rx) = oneshot::channel();
        sender
            .send(Box::new(move |state| {
                let _ = reply.send(op(state));
            }))
            .await
            .map_err(|_| StorageError::WorkerStopped)?;
        rx.await.map_err(|_| StorageError::WorkerStopped)
    }

    /// Drain the queue and join the worker on the calling thread.
    pub fn close(mut self) -> Result<(), StorageError> {
        self.shutdown()
    }
}

impl<S> DbWorker<S> {
    fn shutdown(&mut self) -> Result<(), StorageError> {
        self.sender.take();
        if let Some(join) = self.join.take() {
            join.join().map_err(|_| StorageError::WorkerStopped)?;
        }
        Ok(())
    }
}

impl<S> Drop for DbWorker<S> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn enqueue<T>(sender: &mpsc::Sender<T>, item: T, limit: usize) -> Result<(), StorageError> {
    match sender.try_send(item) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(_)) => Err(StorageError::QueueFull { limit }),
        Err(mpsc::error::TrySendError::Closed(_)) => Err(StorageError::WorkerStopped),
    }
}

fn init_connection(
    db_path: &Path,
    timezone: &str,
) -> Result<(Connection, LocalBootstrap), StorageError> {
    let mut conn = Connection::open(db_path)?;
    configure_connection(&conn, true)?;
    check_sqlite_capabilities(&conn)?;
    apply_migrations(&conn, &MIGRATIONS)?;
    let bootstrap = ensure_local_owner_and_home(&mut conn, timezone)?;
    Ok((conn, bootstrap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_queue_returns_queue_full_instead_of_blocking() {
        let (tx, _rx) = mpsc::channel::<u8>(1);
        enqueue(&tx, 1, 1).expect("first item fits");
        assert!(matches!(
            enqueue(&tx, 2, 1),
            Err(StorageError::QueueFull { limit: 1 })
        ));
    }
}
