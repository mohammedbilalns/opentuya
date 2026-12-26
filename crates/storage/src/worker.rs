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
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use tuya_domain::{HomeId, UserId};

/// Default upper bound on queued database requests.
pub const DEFAULT_QUEUE_CAPACITY: usize = 64;

enum WorkerOp {
    Bootstrap {
        timezone: String,
        reply: SyncSender<Result<LocalBootstrap, StorageError>>,
    },
    AuthorizedChannels {
        home_id: HomeId,
        user_id: UserId,
        now_ms: i64,
        reply: SyncSender<Result<Vec<AuthorizedChannel>, StorageError>>,
    },
    SchemaVersion {
        reply: SyncSender<Result<u32, StorageError>>,
    },
    JournalMode {
        reply: SyncSender<Result<String, StorageError>>,
    },
    ForeignKeysEnabled {
        reply: SyncSender<Result<bool, StorageError>>,
    },
    BusyTimeoutMs {
        reply: SyncSender<Result<i64, StorageError>>,
    },
}

/// Handle owning a single dedicated SQLite worker thread and bounded queue.
pub struct DbWorker {
    sender: Option<SyncSender<WorkerOp>>,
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
        if queue_capacity == 0 {
            return Err(StorageError::Invariant {
                message: "worker queue capacity must be greater than 0".to_owned(),
            });
        }
        prepare_private_db_file(db_path)?;

        let (tx, rx) = mpsc::sync_channel::<WorkerOp>(queue_capacity);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<LocalBootstrap, StorageError>>(1);
        let thread_path = db_path.to_path_buf();
        let tz = if timezone.trim().is_empty() {
            DEFAULT_TIMEZONE.to_owned()
        } else {
            timezone.to_owned()
        };

        let join = thread::Builder::new()
            .name("tuyad-db".to_owned())
            .spawn(move || {
                let mut conn = match init_connection(&thread_path, &tz) {
                    Ok((conn, bootstrap)) => {
                        let _ = ready_tx.send(Ok(bootstrap));
                        conn
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                while let Ok(op) = rx.recv() {
                    handle_op(&mut conn, op);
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

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn initial_bootstrap(&self) -> &LocalBootstrap {
        &self.initial_bootstrap
    }

    pub fn bootstrap(&self, timezone: impl Into<String>) -> Result<LocalBootstrap, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::Bootstrap {
            timezone: timezone.into(),
            reply,
        })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    pub fn authorized_channels(
        &self,
        home_id: HomeId,
        user_id: UserId,
        now_ms: i64,
    ) -> Result<Vec<AuthorizedChannel>, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::AuthorizedChannels {
            home_id,
            user_id,
            now_ms,
            reply,
        })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    pub fn schema_version(&self) -> Result<u32, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::SchemaVersion { reply })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::JournalMode { reply })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    pub fn foreign_keys_enabled(&self) -> Result<bool, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::ForeignKeysEnabled { reply })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    pub fn busy_timeout_ms(&self) -> Result<i64, StorageError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.dispatch(WorkerOp::BusyTimeoutMs { reply })?;
        rx.recv().map_err(|_| StorageError::WorkerStopped)?
    }

    /// Close the request queue and wait for the worker thread to exit cleanly.
    pub fn close(mut self) -> Result<(), StorageError> {
        self.shutdown();
        Ok(())
    }

    fn dispatch(&self, op: WorkerOp) -> Result<(), StorageError> {
        let sender = self.sender.as_ref().ok_or(StorageError::WorkerStopped)?;
        enqueue(sender, op, self.queue_capacity)
    }

    fn shutdown(&mut self) {
        self.sender.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for DbWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn enqueue<T>(sender: &SyncSender<T>, item: T, limit: usize) -> Result<(), StorageError> {
    match sender.try_send(item) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err(StorageError::QueueFull { limit }),
        Err(TrySendError::Disconnected(_)) => Err(StorageError::WorkerStopped),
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

fn handle_op(conn: &mut Connection, op: WorkerOp) {
    match op {
        WorkerOp::Bootstrap { timezone, reply } => {
            let _ = reply.send(ensure_local_owner_and_home(conn, &timezone));
        }
        WorkerOp::AuthorizedChannels {
            home_id,
            user_id,
            now_ms,
            reply,
        } => {
            let _ = reply.send(list_authorized_channels(conn, &home_id, &user_id, now_ms));
        }
        WorkerOp::SchemaVersion { reply } => {
            let _ = reply.send(schema_version(conn));
        }
        WorkerOp::JournalMode { reply } => {
            let _ = reply.send(journal_mode(conn));
        }
        WorkerOp::ForeignKeysEnabled { reply } => {
            let _ = reply.send(foreign_keys_enabled(conn));
        }
        WorkerOp::BusyTimeoutMs { reply } => {
            let _ = reply.send(busy_timeout_ms(conn));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_queue_returns_queue_full_instead_of_blocking() {
        let (tx, _rx) = mpsc::sync_channel::<u8>(1);
        enqueue(&tx, 1, 1).expect("first item fits");
        assert!(matches!(
            enqueue(&tx, 2, 1),
            Err(StorageError::QueueFull { limit: 1 })
        ));
    }
}
