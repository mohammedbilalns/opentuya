use std::collections::HashMap;
use std::time::Instant;
use tuya_device_manager::{
    AuthError, ChannelState, CommandEngine, CommandError, CommandRecord, CommandStatus,
    CommandStore, CommandTransport, DeviceAuthenticator, DeviceManager, EngineConfig,
    ObservationReport, ReconnectPolicy, WriteCommand,
};
use tuya_domain::{
    ChannelId, ChannelKind, Clock, ConnectionState, DeviceId, FakeClock, HomeId, ObservationSource,
    PropertyValue, RequestId, UserId,
};

#[derive(Default)]
struct BenchStore {
    cmds: HashMap<String, CommandRecord>,
}

impl CommandStore for BenchStore {
    fn may_control(
        &self,
        _: &HomeId,
        _: &UserId,
        _: &ChannelId,
        _: u64,
    ) -> Result<bool, CommandError> {
        Ok(true)
    }

    fn get_command(
        &self,
        _: &HomeId,
        _: &UserId,
        r: &RequestId,
    ) -> Result<Option<CommandRecord>, CommandError> {
        Ok(self.cmds.get(r.as_str()).cloned())
    }

    fn insert_pending(&mut self, record: &CommandRecord) -> Result<(), CommandError> {
        self.cmds
            .insert(record.request_id.as_str().to_owned(), record.clone());
        Ok(())
    }

    fn finish_command(
        &mut self,
        _: &HomeId,
        _: &UserId,
        r: &RequestId,
        s: CommandStatus,
        ms: u64,
    ) -> Result<(), CommandError> {
        if let Some(rec) = self.cmds.get_mut(r.as_str()) {
            rec.status = s;
            rec.finished_ms = Some(ms);
        }
        Ok(())
    }

    fn upsert_observation(
        &mut self,
        _: &HomeId,
        _: &ChannelId,
        _: &PropertyValue,
        _: ObservationSource,
        _: u64,
        _: u64,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    fn recover_interrupted_pending(&mut self, _: u64) -> Result<Vec<CommandRecord>, CommandError> {
        Ok(Vec::new())
    }
}

struct BenchTransport;

impl CommandTransport for BenchTransport {
    fn lan_available(&self, _: &DeviceId) -> bool {
        true
    }
    fn cloud_available(&self, _: &DeviceId) -> bool {
        false
    }
    fn send_write(
        &mut self,
        _: ObservationSource,
        _: &DeviceId,
        _: &ChannelId,
        _: &PropertyValue,
    ) -> Result<(), CommandError> {
        Ok(())
    }
    fn query_status(
        &mut self,
        _: ObservationSource,
        _: &DeviceId,
        _: &ChannelId,
    ) -> Result<(), CommandError> {
        Ok(())
    }
}

struct OkAuth;
impl DeviceAuthenticator for OkAuth {
    fn authenticate(&mut self, _: &DeviceId, _: &str, _: &str) -> Result<(), AuthError> {
        Ok(())
    }
}

#[test]
fn simulator_100_confirmations_and_recovery_latency() {
    let h1 = HomeId::new("h1").expect("h1");
    let d1 = DeviceId::new("d1").expect("d1");
    let c1 = ChannelId::new("c1").expect("c1");
    let u1 = UserId::new("u1").expect("u1");
    let clock = FakeClock::new(1_000);
    let mut engine = CommandEngine::new(EngineConfig::default());
    engine.register_channel(
        c1.clone(),
        ChannelState {
            home_id: h1.clone(),
            device_id: d1.clone(),
            kind: ChannelKind::Switch,
            lan_verified: true,
            cloud_verified: false,
            int_range: None,
            observed_value: Some(PropertyValue::Bool(false)),
            observed_ms: Some(1_000),
            source: Some(ObservationSource::Lan),
            revision: 1,
            pending: None,
        },
    );
    let mut store = BenchStore::default();
    let mut tr = BenchTransport;
    let mut latencies_us = Vec::with_capacity(100);
    let mut timeouts = 0usize;

    for i in 0..100u64 {
        let desired = PropertyValue::Bool(i % 2 == 0);
        let req = RequestId::new(format!("bench_{i}")).expect("req");
        let start = Instant::now();
        engine
            .submit(
                WriteCommand {
                    home_id: h1.clone(),
                    actor_id: u1.clone(),
                    request_id: req.clone(),
                    device_id: d1.clone(),
                    channel_id: c1.clone(),
                    desired: desired.clone(),
                    expected_revision: None,
                },
                &clock,
                &mut store,
                &tr,
            )
            .expect("submit");
        engine.dispatch_ready(&clock, &mut store, &mut tr);
        engine
            .apply_report(
                ObservationReport {
                    device_id: d1.clone(),
                    channel_id: c1.clone(),
                    value: desired,
                    source: ObservationSource::Lan,
                    observed_ms: clock.now_ms(),
                },
                &mut store,
            )
            .expect("report");
        latencies_us.push(start.elapsed().as_nanos() as f64 / 1_000.0);
        if store
            .get_command(&h1, &u1, &req)
            .expect("get")
            .is_some_and(|r| r.status != CommandStatus::Confirmed)
        {
            timeouts += 1;
        }
        clock.advance_ms(10);
    }
    latencies_us.sort_by(|a, b| a.total_cmp(b));
    let p50 = latencies_us[49];
    let p95 = latencies_us[94];
    assert_eq!(timeouts, 0);

    // Measure simulated reconnect recovery time for 3 modules (18 channels conceptually).
    let mut mgr = DeviceManager::new(ReconnectPolicy::default());
    for i in 0..3 {
        mgr.register_module(
            DeviceId::new(format!("m{i}")).expect("id"),
            format!("v{i}"),
            Some(format!("192.0.2.{}", 10 + i)),
            ConnectionState::Offline,
        )
        .expect("reg");
    }
    let rec_start = Instant::now();
    let mut auth = OkAuth;
    mgr.handle_resume(&clock, &mut auth);
    let rec_us = rec_start.elapsed().as_nanos() as f64 / 1_000.0;
    for i in 0..3 {
        assert_eq!(
            mgr.module(&DeviceId::new(format!("m{i}")).expect("id"))
                .expect("m")
                .state,
            ConnectionState::Online
        );
    }
    println!(
        "BENCH confirmations=100 p50_us={p50:.2} p95_us={p95:.2} timeouts={timeouts} reconnect_3_modules_us={rec_us:.2}"
    );
}
