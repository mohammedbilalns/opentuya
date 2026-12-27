//! Bounded background IPC calls with completion on the GTK main context.

use adw::glib;
use libadwaita as adw;
use serde_json::Value;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use tokio::sync::oneshot;
use tuya_desktop::ipc_client::DesktopIpcClient;

type Job = Box<dyn FnOnce(&DesktopIpcClient) + Send>;

pub const IPC_BUSY: &str = "Desktop is busy. Try again shortly.";

#[derive(Clone)]
pub struct IpcWorker {
    queue: SyncSender<Job>,
    closed: Arc<AtomicBool>,
}

impl IpcWorker {
    pub fn new(client: &DesktopIpcClient, count: usize, capacity: usize) -> io::Result<Self> {
        let (queue, pending) = sync_channel::<Job>(capacity);
        let pending = Arc::new(Mutex::new(pending));
        let closed = Arc::new(AtomicBool::new(false));
        for _ in 0..count {
            let pending = Arc::clone(&pending);
            let closed = Arc::clone(&closed);
            let client = client.clone();
            thread::Builder::new()
                .name("opentuya-ipc".to_owned())
                .spawn(move || {
                    while let Ok(job) = pending
                        .lock()
                        .map_or_else(|_| Err(()), |rx| rx.recv().map_err(|_| ()))
                    {
                        if !closed.load(Ordering::Acquire) {
                            job(&client);
                        }
                    }
                })?;
        }
        Ok(Self { queue, closed })
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn run<F>(
        &self,
        job: impl FnOnce(&DesktopIpcClient) -> Result<Value, String> + Send + 'static,
        on_done: F,
    ) where
        F: FnOnce(Result<Value, String>) + 'static,
    {
        let (reply, receive) = oneshot::channel();
        let queued = self.queue.try_send(Box::new(move |client| {
            let _ = reply.send(job(client));
        }));
        let closed = Arc::clone(&self.closed);
        glib::MainContext::default().spawn_local(async move {
            let result = match queued {
                Ok(()) => receive
                    .await
                    .unwrap_or_else(|_| Err("IPC worker stopped".to_owned())),
                Err(TrySendError::Full(_)) => Err(IPC_BUSY.to_owned()),
                Err(TrySendError::Disconnected(_)) => Err("IPC worker stopped".to_owned()),
            };
            if !closed.load(Ordering::Acquire) {
                on_done(result);
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_ipc<F>(
    worker: IpcWorker,
    op: &'static str,
    home: Option<String>,
    channel: Option<String>,
    group: Option<String>,
    value: Option<bool>,
    expected_revision: Option<u64>,
    payload: Option<Value>,
    on_done: F,
) where
    F: FnOnce(Result<Value, String>) + 'static,
{
    worker.run(
        move |client| {
            client.call(
                op,
                home.as_deref(),
                channel.as_deref(),
                group.as_deref(),
                value,
                expected_revision,
                payload,
            )
        },
        on_done,
    );
}
