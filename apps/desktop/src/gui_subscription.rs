//! Own the desktop's observation stream and coalesce bursts to the newest snapshot.

use serde_json::Value;
use std::io;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::sync::watch;
use tuya_desktop::ipc_client::DesktopIpcClient;

const RECONNECT_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionHome {
    pub id: String,
    pub generation: u64,
}

pub struct SubscriptionUpdate {
    pub home: SubscriptionHome,
    pub snapshot: Value,
}

type Latest = Arc<Mutex<Option<SubscriptionUpdate>>>;

pub struct SubscriptionUpdates {
    ready: watch::Receiver<()>,
    latest: Latest,
}

impl SubscriptionUpdates {
    pub async fn next(&mut self) -> Option<SubscriptionUpdate> {
        loop {
            self.ready.changed().await.ok()?;
            let newest = self.latest.lock().ok()?.take();
            if newest.is_some() {
                return newest;
            }
        }
    }
}

pub struct Subscription {
    target: watch::Sender<Option<SubscriptionHome>>,
}

impl Subscription {
    pub fn start(client: DesktopIpcClient) -> io::Result<(Self, SubscriptionUpdates)> {
        let (target, receiver) = watch::channel(None);
        let (publish, ready) = watch::channel(());
        let latest = Latest::default();
        let published = Arc::clone(&latest);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        thread::Builder::new()
            .name("opentuya-observations".to_owned())
            .spawn(move || runtime.block_on(run(&client, receiver, &publish, &published)))?;
        Ok((Self { target }, SubscriptionUpdates { ready, latest }))
    }

    pub fn select(&self, home: Option<SubscriptionHome>) {
        self.target.send_if_modified(|target| {
            if *target == home {
                return false;
            }
            *target = home;
            true
        });
    }
}

async fn run(
    client: &DesktopIpcClient,
    mut targets: watch::Receiver<Option<SubscriptionHome>>,
    updates: &watch::Sender<()>,
    latest: &Latest,
) {
    loop {
        let target = targets.borrow_and_update().clone();
        if let Some(home) = target {
            tokio::select! {
                changed = targets.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    continue;
                }
                () = receive(client, &home, updates, latest) => {}
            }
            tokio::select! {
                changed = targets.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = tokio::time::sleep(RECONNECT_INTERVAL) => {}
            }
        } else if targets.changed().await.is_err() {
            return;
        }
    }
}

async fn receive(
    client: &DesktopIpcClient,
    home: &SubscriptionHome,
    updates: &watch::Sender<()>,
    latest: &Latest,
) {
    let Ok((mut snapshot, mut stream)) = client.subscribe(&home.id).await else {
        return;
    };
    loop {
        {
            let Ok(mut latest) = latest.lock() else {
                return;
            };
            *latest = Some(SubscriptionUpdate {
                home: home.clone(),
                snapshot,
            });
        }
        if updates.send(()).is_err() {
            return;
        }
        let Ok(next) = stream.next_snapshot().await else {
            return;
        };
        snapshot = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    struct SocketPath(PathBuf);

    impl Drop for SocketPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    async fn accept_home(listener: &UnixListener, expected: &str) -> UnixStream {
        let (socket, _) = listener.accept().await.expect("accept subscription");
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .expect("read subscription request");
        let request: Value = serde_json::from_str(&line).expect("decode subscription request");
        assert_eq!(request["op"], "subscribe");
        assert_eq!(request["home"], expected);
        let snapshot = json!({
            "event": "snapshot",
            "data": {"selected_home_id": expected, "channels": []},
        });
        let mut socket = reader.into_inner();
        socket
            .write_all(format!("{snapshot}\n").as_bytes())
            .await
            .expect("send initial snapshot");
        socket
    }

    #[tokio::test(flavor = "current_thread")]
    async fn closes_old_connection_on_home_change_and_subscriber_drop() {
        let mut suffix = [0; 8];
        getrandom::fill(&mut suffix).expect("unique test socket path");
        let path = SocketPath(std::env::temp_dir().join(format!(
            "opentuya-desktop-{:x}.sock",
            u64::from_ne_bytes(suffix),
        )));
        let listener = UnixListener::bind(&path.0).expect("bind test listener");
        let client = DesktopIpcClient::new(Some(path.0.clone())).expect("initialize IPC client");
        let (subscription, mut updates) = Subscription::start(client).expect("start subscription");
        let home = |id: &str, generation| {
            Some(SubscriptionHome {
                id: id.to_owned(),
                generation,
            })
        };

        tokio::time::timeout(Duration::from_secs(5), async {
            subscription.select(home("home1", 1));
            let mut first = accept_home(&listener, "home1").await;
            let update = updates.next().await.expect("receive first snapshot");
            assert_eq!(update.snapshot["selected_home_id"], "home1");
            assert_eq!(update.home.generation, 1);

            subscription.select(home("home2", 2));
            assert_eq!(first.read(&mut [0]).await.expect("read old socket EOF"), 0);
            let mut second = accept_home(&listener, "home2").await;
            let update = updates.next().await.expect("receive second snapshot");
            assert_eq!(update.snapshot["selected_home_id"], "home2");
            assert_eq!(update.home.generation, 2);

            drop(subscription);
            assert_eq!(
                second.read(&mut [0]).await.expect("read final socket EOF"),
                0
            );
            assert!(updates.next().await.is_none());
        })
        .await
        .expect("finish test before deadline");
    }
}
