use std::time::Duration;
use tuya_domain::{
    AdapterError, ChannelId, ChannelKind, Clock, ConnectionState, DeviceEvent, DeviceId,
    DisplayName, FakeAdapter, FakeClock, PropertyValue, RequestId, fixtures,
};

#[test]
fn fixtures_cover_eight_two_unknown_and_offline_devices() {
    let eight = fixtures::eight_channel_device().expect("eight-channel fixture");
    let switch_dps: Vec<u16> = eight
        .channels()
        .iter()
        .filter(|ch| ch.kind() == ChannelKind::Switch)
        .filter_map(|ch| ch.lan_dp())
        .collect();
    assert_eq!(switch_dps, vec![1, 2, 3, 4, 5, 6, 141, 171]);
    assert!(
        eight
            .channels()
            .iter()
            .filter(|ch| matches!(ch.lan_dp(), Some(7 | 8 | 13)))
            .all(|ch| !ch.is_writable())
    );

    let two = fixtures::two_channel_device().expect("two-channel fixture");
    assert_eq!(two.channels().len(), 2);
    assert!(two.channels().iter().all(|ch| ch.is_writable()));

    let unknown = fixtures::unknown_device().expect("unknown fixture");
    assert_eq!(unknown.state(), ConnectionState::Unsupported);
    assert!(unknown.channels().iter().all(|ch| !ch.is_writable()));

    let offline = fixtures::offline_device().expect("offline fixture");
    assert_eq!(offline.state(), ConnectionState::Offline);
    assert!(offline.channels().iter().all(|ch| ch.observed().is_none()));
}

#[test]
fn renaming_display_names_preserves_immutable_ids() {
    let mut home = fixtures::synthetic_home().expect("home fixture");
    let home_id = home.id().clone();
    home.rename(DisplayName::new("Renamed Home").expect("valid name"));
    assert_eq!(home.id(), &home_id);
    assert_eq!(home.name().as_str(), "Renamed Home");

    let mut device = fixtures::two_channel_device().expect("two-channel fixture");
    let device_id = device.id().clone();
    device.rename(DisplayName::new("Renamed Module").expect("valid name"));
    assert_eq!(device.id(), &device_id);
    assert_eq!(device.name().as_str(), "Renamed Module");

    let mut owner = fixtures::synthetic_owner().expect("owner fixture");
    let owner_id = owner.id().clone();
    owner.rename(DisplayName::new("Primary Owner").expect("valid name"));
    assert_eq!(owner.id(), &owner_id);
}

#[test]
fn fake_adapter_delays_reports_without_prematurely_mutating_state() {
    let clock = FakeClock::new(fixtures::FIXTURE_EPOCH_MS);
    let mut adapter = FakeAdapter::new(clock.clone(), fixtures::all_devices().expect("fixtures"));
    let dev_id = DeviceId::new("dev_syn_eight").expect("device id");
    let ch_id = ChannelId::new("ch_syn_eight_7").expect("channel id");
    let req_id = RequestId::new("req_delay_1").expect("request id");

    adapter
        .configure_report_delay(&dev_id, 500)
        .expect("configure delay");
    let event_id = adapter
        .send_write(&req_id, &dev_id, &ch_id, PropertyValue::Bool(true))
        .expect("send write");

    // Observed state must stay false until the delayed report arrives.
    assert_eq!(
        adapter
            .device(&dev_id)
            .and_then(|d| d.channel(&ch_id))
            .and_then(|c| c.observed())
            .map(|o| &o.value),
        Some(&PropertyValue::Bool(false))
    );
    assert!(adapter.drain_ready().is_empty());

    clock.advance(Duration::from_millis(499));
    assert!(adapter.drain_ready().is_empty());

    clock.advance(Duration::from_millis(1));
    let events = adapter.drain_ready();
    assert_eq!(
        events,
        vec![DeviceEvent::Reported {
            event_id,
            device_id: dev_id.clone(),
            channel_id: ch_id.clone(),
            dp: 141,
            value: PropertyValue::Bool(true),
            observed_ms: clock.now_ms(),
        }]
    );
    let obs = adapter
        .device(&dev_id)
        .and_then(|d| d.channel(&ch_id))
        .and_then(|c| c.observed())
        .expect("updated observation");
    assert_eq!(obs.value, PropertyValue::Bool(true));
    assert_eq!(obs.revision, 2);
}

#[test]
fn fake_adapter_handles_disconnects_and_reconnects() {
    let clock = FakeClock::new(10_000);
    let mut adapter = FakeAdapter::new(clock.clone(), fixtures::all_devices().expect("fixtures"));
    let dev_id = DeviceId::new("dev_syn_two").expect("device id");
    let ch_id = ChannelId::new("ch_syn_two_1").expect("channel id");
    let unknown_id = DeviceId::new("dev_syn_unknown").expect("unknown id");
    let req_id = RequestId::new("req_disc_1").expect("request id");

    adapter
        .configure_report_delay(&dev_id, 200)
        .expect("configure delay");
    adapter
        .send_write(&req_id, &dev_id, &ch_id, PropertyValue::Bool(true))
        .expect("queued write");

    // Disconnecting drops the in-flight report and rejects further writes.
    adapter.disconnect(&dev_id).expect("disconnect");
    clock.advance_ms(500);
    let events = adapter.drain_ready();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        DeviceEvent::ConnectionChanged {
            state: ConnectionState::Offline,
            ..
        }
    ));
    assert_eq!(
        adapter.send_write(&req_id, &dev_id, &ch_id, PropertyValue::Bool(true)),
        Err(AdapterError::Offline(dev_id.clone()))
    );

    adapter.reconnect(&dev_id).expect("reconnect");
    assert_eq!(
        adapter.drain_ready(),
        vec![DeviceEvent::ConnectionChanged {
            event_id: 3,
            device_id: dev_id,
            state: ConnectionState::Online,
            at_ms: clock.now_ms(),
        }]
    );

    // Reconnecting an unsupported device never promotes it to writable.
    adapter.disconnect(&unknown_id).expect("disconnect unknown");
    adapter.reconnect(&unknown_id).expect("reconnect unknown");
    assert_eq!(
        adapter.device(&unknown_id).map(|device| device.state()),
        Some(ConnectionState::Unsupported)
    );
}

#[test]
fn fake_adapter_emits_duplicates_without_double_bumping_revision() {
    let clock = FakeClock::new(5_000);
    let mut adapter = FakeAdapter::new(clock, fixtures::all_devices().expect("fixtures"));
    let dev_id = DeviceId::new("dev_syn_two").expect("device id");
    let ch_id = ChannelId::new("ch_syn_two_1").expect("channel id");
    let req_id = RequestId::new("req_dup_1").expect("request id");

    adapter
        .configure_duplicate_count(&dev_id, 2)
        .expect("configure duplicates");
    let event_id = adapter
        .send_write(&req_id, &dev_id, &ch_id, PropertyValue::Bool(true))
        .expect("send write");

    let events = adapter.drain_ready();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|event| event.event_id() == event_id));

    adapter
        .inject_duplicate(events[0].clone())
        .expect("inject duplicate");
    assert_eq!(adapter.drain_ready().len(), 1);

    let obs = adapter
        .device(&dev_id)
        .and_then(|d| d.channel(&ch_id))
        .and_then(|c| c.observed())
        .expect("observation");
    assert_eq!(obs.revision, 2);
}

#[test]
fn fake_adapter_rejects_readonly_unverified_invalid_values_and_overflow() {
    let clock = FakeClock::new(1_000);
    let mut adapter =
        FakeAdapter::new(clock, fixtures::all_devices().expect("fixtures")).with_queue_limit(1);
    let eight = DeviceId::new("dev_syn_eight").expect("eight id");
    let timer_ch = ChannelId::new("ch_syn_eight_timer_7").expect("timer id");
    let master_ch = ChannelId::new("ch_syn_eight_master").expect("master id");
    let switch_ch = ChannelId::new("ch_syn_eight_1").expect("switch id");
    let unknown_dev = DeviceId::new("dev_syn_unknown").expect("unknown id");
    let unknown_ch = ChannelId::new("ch_syn_unknown_dp1").expect("unknown ch");
    let req = RequestId::new("req_err").expect("req");

    assert_eq!(
        adapter.send_write(&req, &eight, &timer_ch, PropertyValue::Integer(1)),
        Err(AdapterError::ReadOnlyChannel {
            device_id: eight.clone(),
            channel_id: timer_ch,
        })
    );
    assert_eq!(
        adapter.send_write(&req, &eight, &master_ch, PropertyValue::Bool(true)),
        Err(AdapterError::UnverifiedMapping {
            device_id: eight.clone(),
            channel_id: master_ch,
        })
    );
    assert_eq!(
        adapter.send_write(&req, &unknown_dev, &unknown_ch, PropertyValue::Bool(true)),
        Err(AdapterError::Unsupported(unknown_dev))
    );
    assert_eq!(
        adapter.send_write(&req, &eight, &switch_ch, PropertyValue::Integer(1)),
        Err(AdapterError::InvalidValue {
            device_id: eight.clone(),
            channel_id: switch_ch.clone(),
        })
    );
    adapter
        .send_write(&req, &eight, &switch_ch, PropertyValue::Bool(true))
        .expect("fills limit of 1");
    assert_eq!(
        adapter.send_write(&req, &eight, &switch_ch, PropertyValue::Bool(false)),
        Err(AdapterError::QueueFull { limit: 1 })
    );
}
