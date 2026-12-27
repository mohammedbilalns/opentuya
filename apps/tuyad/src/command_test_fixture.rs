use crate::backend::RealDaemon;
use crate::backend_tests::{
    DEVICE_ID, HOME_ID, LOCAL_KEY, LoopbackSecretStore, read_request_frame, temp_db_path,
};
use crate::lan::LanPool;
use rustuya_core::crypto::TuyaCipher;
use rustuya_core::{CommandType, frame};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};
use tuya_ipc::{AsyncIpcHandler, IpcRequest, PROTOCOL_VERSION};
use tuya_storage::{KeyringState, LocalKey, SecretRef, SecretStore, SecretStoreError};

struct CountingStore {
    inner: LoopbackSecretStore,
    reads: AtomicUsize,
}

impl SecretStore for CountingStore {
    fn state(&self) -> KeyringState {
        self.inner.state()
    }

    fn put(&self, key_ref: &SecretRef, secret: &LocalKey) -> Result<(), SecretStoreError> {
        self.inner.put(key_ref, secret)
    }

    fn get(&self, key_ref: &SecretRef) -> Result<Option<LocalKey>, SecretStoreError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.get(key_ref)
    }

    fn delete(&self, key_ref: &SecretRef) -> Result<(), SecretStoreError> {
        self.inner.delete(key_ref)
    }
}

#[derive(Default)]
struct LoopbackControls {
    count: AtomicUsize,
    first_received: Notify,
    release_first: Notify,
}

pub(super) struct Fixture {
    dir: PathBuf,
    path: PathBuf,
    port: u16,
    store: Arc<CountingStore>,
    controls: Arc<LoopbackControls>,
    server: JoinHandle<()>,
}

impl Fixture {
    pub(super) async fn new(hold_first: bool) -> (Self, RealDaemon) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback listener");
        let controls = Arc::new(LoopbackControls::default());
        let server_controls = Arc::clone(&controls);
        let port = listener.local_addr().expect("loopback address").port();
        let server = tokio::spawn(async move {
            let mut sessions = JoinSet::new();
            loop {
                tokio::select! {
                    _ = sessions.join_next(), if !sessions.is_empty() => {}
                    accepted = listener.accept() => {
                        let (mut stream, _) = accepted.expect("accept loopback connection");
                        let controls = Arc::clone(&server_controls);
                        sessions.spawn(async move {
                            let report = report_frame();
                            while let Some(operation) = read_request_frame(&mut stream).await {
                                if operation == CommandType::Control.code()
                                    && controls.count.fetch_add(1, Ordering::Relaxed) == 0
                                {
                                    controls.first_received.notify_one();
                                    if hold_first {
                                        controls.release_first.notified().await;
                                    }
                                }
                                if stream.write_all(&report).await.is_err() {
                                    break;
                                }
                            }
                        });
                    }
                }
            }
        });
        let (dir, path) = temp_db_path();
        let store = Arc::new(CountingStore {
            inner: LoopbackSecretStore {
                key: LocalKey::new(
                    String::from_utf8(LOCAL_KEY.to_vec()).expect("test key is ASCII"),
                )
                .expect("valid test key"),
            },
            reads: AtomicUsize::new(0),
        });
        let fixture = Self {
            dir,
            path,
            port,
            store,
            controls,
            server,
        };
        let daemon = fixture.open();
        daemon.with_core(|core| {
            core.conn.execute(
                "INSERT INTO devices (home_id, id, vendor_id, name, protocol, host_hint, key_ref)
                 VALUES (?1, 'dev_test', ?2, 'Test module', '3.3', '127.0.0.1', 'keyring:test');",
                [HOME_ID, DEVICE_ID],
            ).expect("insert module");
            core.conn.execute_batch(
                "INSERT INTO channels (home_id,id,device_id,name,kind,lan_dp,lan_verified)
                 VALUES ('h_local_default','ch_a','dev_test','Switch A','switch',1,1),
                        ('h_local_default','ch_b','dev_test','Switch B','switch',2,1),
                        ('h_local_default','ch_other','dev_test','Other switch','switch',3,1);
                 INSERT INTO channel_groups (home_id,id,name)
                 VALUES ('h_local_default','grp_test','Test group');
                 INSERT INTO group_channels (home_id,group_id,channel_id)
                 VALUES ('h_local_default','grp_test','ch_a'), ('h_local_default','grp_test','ch_b');",
            ).expect("insert channels and group");
        }).await.expect("database available");
        (fixture, daemon)
    }

    pub(super) fn try_open(&self) -> Result<RealDaemon, String> {
        let mut daemon = RealDaemon::open_at(&self.path, self.store.clone())?;
        daemon.lan_pool = LanPool::with_port(self.port);
        Ok(daemon)
    }

    pub(super) fn open(&self) -> RealDaemon {
        self.try_open().expect("open test database")
    }

    pub(super) async fn start_write(
        &self,
        daemon: &RealDaemon,
        req: IpcRequest,
    ) -> JoinHandle<serde_json::Value> {
        let daemon = daemon.clone();
        let write = tokio::spawn(async move { daemon.handle(&req).await });
        tokio::time::timeout(
            Duration::from_secs(3),
            self.controls.first_received.notified(),
        )
        .await
        .expect("device receives the physical write");
        write
    }
    pub(super) fn release_first(&self) {
        self.controls.release_first.notify_one();
    }

    pub(super) fn sent_count(&self) -> usize {
        self.controls.count.load(Ordering::Relaxed)
    }

    pub(super) fn key_reads(&self) -> usize {
        self.store.reads.load(Ordering::Relaxed)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn report_frame() -> Vec<u8> {
    let cipher = TuyaCipher::new(LOCAL_KEY).expect("test cipher");
    let payload = cipher
        .ecb_encrypt(br#"{"dps":{"1":true,"2":true,"3":true}}"#)
        .expect("encrypt fixture");
    let mut body = 0_u32.to_be_bytes().to_vec();
    body.extend_from_slice(&payload);
    frame::pack_55aa(
        1,
        CommandType::DpQuery.code(),
        &body,
        frame::Integrity::Crc32,
    )
}

pub(super) fn channel_req(id: &str) -> IpcRequest {
    IpcRequest {
        v: PROTOCOL_VERSION,
        id: id.to_owned(),
        op: "channel.set".to_owned(),
        home: Some(HOME_ID.to_owned()),
        device: None,
        channel: Some("ch_a".to_owned()),
        group: None,
        value: Some(true),
        expected_revision: None,
        since_cursor: None,
        instance_id: None,
        payload: None,
    }
}

pub(super) fn group_req(id: &str) -> IpcRequest {
    let mut req = channel_req(id);
    req.op = "group.set".to_owned();
    req.channel = None;
    req.group = Some("grp_test".to_owned());
    req
}
