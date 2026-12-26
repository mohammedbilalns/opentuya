use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tuya_cloud::{
    AccountKey, AccountTokenRegistry, AccountTokens, CapabilityStatus, CapabilityTable,
    CloudCapability, CloudError, CloudSyncSource, DeveloperConfig, FallbackDecision,
    LocalDeviceState, SyncPage, UpstreamDevice, decide_cloud_fallback, fetch_all_pages,
    match_upstream_to_local, resync_preserving_local,
};

struct PagedFixture;

impl CloudSyncSource for PagedFixture {
    fn fetch_page(
        &mut self,
        account: &AccountKey,
        cursor: Option<&str>,
    ) -> Result<SyncPage, CloudError> {
        match cursor {
            None => Ok(SyncPage {
                homes: vec![format!("{}_home_1", account.region)],
                devices: vec![UpstreamDevice {
                    upstream_id: "shared_id_1".to_owned(),
                    name: "Vendor Name 1".to_owned(),
                    room_name: Some("Hall".to_owned()),
                    supported_functions: vec!["switch_1".to_owned()],
                    online: true,
                }],
                next_cursor: Some("page2".to_owned()),
            }),
            Some("page2") => Ok(SyncPage {
                homes: vec![],
                devices: vec![UpstreamDevice {
                    upstream_id: "shared_id_2".to_owned(),
                    name: "Vendor Name 2".to_owned(),
                    room_name: None,
                    supported_functions: vec!["switch_1".to_owned()],
                    online: false,
                }],
                next_cursor: None,
            }),
            Some(_) => Err(CloudError::Outage("unexpected cursor".to_owned())),
        }
    }
}

#[test]
fn isolates_india_and_uae_accounts_and_serializes_token_refresh() {
    let dev_cfg = DeveloperConfig {
        client_id_env: "TUYA_CLOUD_CLIENT_ID".to_owned(),
        endpoint: "https://openapi.tuyain.com".to_owned(),
        qr_login_authorized: false,
    };
    assert_eq!(
        dev_cfg.ensure_qr_login_allowed(),
        Err(CloudError::QrLoginUnauthorized)
    );

    let in_key = AccountKey {
        provider: "tuya".to_owned(),
        region: "in".to_owned(),
        upstream_uid: "uid_overlap".to_owned(),
    };
    let ae_key = AccountKey {
        provider: "tuya".to_owned(),
        region: "ae".to_owned(),
        upstream_uid: "uid_overlap".to_owned(),
    };

    let registry = Arc::new(AccountTokenRegistry::default());
    registry.put(
        in_key.clone(),
        AccountTokens::new("tok_in_v1".to_owned(), 1, 100),
    );
    registry.put(
        ae_key.clone(),
        AccountTokens::new("tok_ae_v1".to_owned(), 1, 5_000),
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let reg = Arc::clone(&registry);
        let key = in_key.clone();
        let cnt = Arc::clone(&calls);
        handles.push(std::thread::spawn(move || {
            reg.refresh_if_expired(&key, 200, |old| {
                let next_gen = old.map_or(1, |t| t.generation + 1);
                cnt.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
                Ok(AccountTokens::new("tok_in_v2".to_owned(), next_gen, 9_000))
            })
            .expect("refresh ok")
        }));
    }
    for h in handles {
        let tok = h.join().expect("join");
        assert!(tok.matches_generation(2));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "refresh must be serialized"
    );
    // UAE token stays untouched.
    assert!(
        registry
            .get(&ae_key)
            .expect("ae token")
            .matches_generation(1)
    );
    assert!(!format!("{:?}", registry.get(&ae_key)).contains("tok_ae_v1"));
}

#[test]
fn paginates_preserves_local_labels_and_guards_cloud_fallback() {
    let in_key = AccountKey {
        provider: "tuya".to_owned(),
        region: "in".to_owned(),
        upstream_uid: "u1".to_owned(),
    };
    let mut src = PagedFixture;
    let snap = fetch_all_pages(&in_key, &mut src, 5).expect("sync");
    assert_eq!(snap.pages_fetched, 2);
    assert_eq!(snap.devices.len(), 2);

    let locals = vec![
        LocalDeviceState {
            local_id: "dev_1".to_owned(),
            verified_vendor_id: "shared_id_1".to_owned(),
            local_label: "Porch".to_owned(),
            groups: vec!["evening-lights".to_owned()],
            controls_enabled: true,
        },
        LocalDeviceState {
            local_id: "dev_gone".to_owned(),
            verified_vendor_id: "removed_id".to_owned(),
            local_label: "Old Lamp".to_owned(),
            groups: vec!["evening-lights".to_owned()],
            controls_enabled: true,
        },
    ];
    let report = resync_preserving_local(&locals, &snap.devices);
    assert_eq!(report.preserved_devices[0].local_label, "Porch");
    assert_eq!(report.preserved_devices[0].groups, vec!["evening-lights"]);
    assert_eq!(report.removed_preview, vec!["dev_gone"]);
    assert_eq!(report.disabled_controls, vec!["dev_gone"]);

    // Ambiguous match requires owner confirmation.
    let dup = vec![locals[0].clone(), locals[0].clone()];
    assert!(matches!(
        match_upstream_to_local("shared_id_1", &dup, false),
        Err(CloudError::AmbiguousDeviceMatch(_))
    ));
    assert!(
        match_upstream_to_local("shared_id_1", &dup, true)
            .expect("confirmed")
            .is_some()
    );

    // Pre-dispatch LAN loss allows verified cloud fallback; post-dispatch timeout never replays.
    assert_eq!(
        decide_cloud_fallback(false, false, true, true),
        FallbackDecision::UseCloudPreDispatch
    );
    assert_eq!(
        decide_cloud_fallback(true, false, true, true),
        FallbackDecision::NoReplayYieldUnknown
    );
    assert_eq!(
        decide_cloud_fallback(false, false, false, true),
        FallbackDecision::Unavailable
    );

    let mut caps = CapabilityTable::default();
    assert!(!caps.is_supported(CloudCapability::Control));
    caps.set(CloudCapability::Control, CapabilityStatus::Supported);
    assert!(caps.is_supported(CloudCapability::Control));
}
