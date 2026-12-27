use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::VecDeque;
use std::sync::Mutex;
use tuya_cloud::{
    CloudCredentials, CloudError, EMPTY_BODY_SHA256, OpenApiHttp, fetch_devices_as_tinytuya_json,
    region_endpoint, sign_get_request,
};
use tuya_storage::parse_tinytuya_export;

struct FakeHttp {
    responses: Mutex<VecDeque<Result<String, CloudError>>>,
    seen_urls: Mutex<Vec<String>>,
}

impl FakeHttp {
    fn new(responses: Vec<Result<String, CloudError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            seen_urls: Mutex::new(Vec::new()),
        }
    }
}

impl OpenApiHttp for FakeHttp {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> Result<String, CloudError> {
        self.seen_urls
            .lock()
            .expect("seen_urls lock")
            .push(url.to_owned());
        assert!(
            headers
                .iter()
                .any(|(k, v)| *k == "sign_method" && v == "HMAC-SHA256")
        );
        self.responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("queued response")
    }
}

#[test]
fn maps_supported_regions_and_redacts_credentials_debug() {
    assert_eq!(
        region_endpoint("IN").expect("IN"),
        "https://openapi.tuyain.com"
    );
    assert_eq!(
        region_endpoint("eu-w").expect("eu-w"),
        "https://openapi-weaz.tuyaeu.com"
    );
    assert_eq!(
        region_endpoint("US").expect("US"),
        "https://openapi.tuyaus.com"
    );
    assert!(region_endpoint("mars").is_err());

    let creds = CloudCredentials {
        region: "IN".to_owned(),
        client_id: "secret_client_id_value".to_owned(),
        client_secret: "super_secret_key_value".to_owned(),
        device_id: Some("dev_anchor".to_owned()),
        uid: None,
    };
    let dbg = format!("{creds:?}");
    assert!(!dbg.contains("secret_client_id_value"));
    assert!(!dbg.contains("super_secret_key_value"));
    assert!(dbg.contains("[REDACTED]"));
}

#[test]
fn signs_v2_get_requests_with_and_without_access_token() {
    let ts = 1_700_000_000_000_u64;
    let path = "/v1.0/token?grant_type=1";
    let expected_payload = format!("cid123{ts}GET\n{EMPTY_BODY_SHA256}\n\n{path}");
    let mut mac = Hmac::<Sha256>::new_from_slice(b"sec456").expect("hmac key");
    mac.update(expected_payload.as_bytes());
    let expected = hex::encode_upper(mac.finalize().into_bytes());
    assert_eq!(
        sign_get_request("cid123", "sec456", None, ts, path).expect("sign"),
        expected
    );

    let dev_path = "/v1.0/devices/dev1";
    let expected_biz = format!("cid123tok789{ts}GET\n{EMPTY_BODY_SHA256}\n\n{dev_path}");
    let mut mac2 = Hmac::<Sha256>::new_from_slice(b"sec456").expect("hmac key");
    mac2.update(expected_biz.as_bytes());
    let expected2 = hex::encode_upper(mac2.finalize().into_bytes());
    assert_eq!(
        sign_get_request("cid123", "sec456", Some("tok789"), ts, dev_path).expect("sign"),
        expected2
    );
}

#[test]
fn fetches_devices_via_anchor_device_omits_wan_ip_and_parses_for_import() {
    let http = FakeHttp::new(vec![
        Ok(r#"{"success":true,"result":{"access_token":"tok_syn"}}"#.to_owned()),
        Ok(r#"{"success":true,"result":{"uid":"u_syn_1"}}"#.to_owned()),
        Ok(r#"{"success":true,"result":[{"id":"dev_syn_1","name":"Hall Switch","local_key":"0123456789abcdef","product_id":"prod_syn","ip":"203.0.113.9"}]}"#.to_owned()),
    ]);
    let creds = CloudCredentials {
        region: "IN".to_owned(),
        client_id: " cid_syn ".to_owned(),
        client_secret: " sec_syn ".to_owned(),
        device_id: Some("dev_syn_1".to_owned()),
        uid: None,
    };
    let json_text =
        fetch_devices_as_tinytuya_json(&http, &creds, 1_700_000_000_000).expect("fetch succeeds");
    assert!(!json_text.contains("203.0.113.9"));
    let batch = parse_tinytuya_export(&json_text).expect("compatible with import parser");
    assert_eq!(batch.preview().entries.len(), 1);
    assert_eq!(batch.preview().entries[0].name, "Hall Switch");
    assert!(batch.preview().entries[0].host_hint.is_none());
    let urls = http.seen_urls.lock().expect("urls");
    assert_eq!(
        *urls,
        vec![
            "https://openapi.tuyain.com/v1.0/token?grant_type=1",
            "https://openapi.tuyain.com/v1.0/devices/dev_syn_1",
            "https://openapi.tuyain.com/v1.0/users/u_syn_1/devices",
        ]
    );
}

#[test]
fn direct_uid_skips_device_lookup_and_invalid_sign_maps_to_auth_revoked() {
    let http = FakeHttp::new(vec![
        Ok(r#"{"success":true,"result":{"access_token":"tok_syn"}}"#.to_owned()),
        Ok(r#"{"success":true,"result":[]}"#.to_owned()),
    ]);
    let creds = CloudCredentials {
        region: "EU".to_owned(),
        client_id: "cid_syn".to_owned(),
        client_secret: "sec_syn".to_owned(),
        device_id: None,
        uid: Some("u_direct".to_owned()),
    };
    let json_text = fetch_devices_as_tinytuya_json(&http, &creds, 1_700_000_000_000)
        .expect("direct uid succeeds");
    assert_eq!(json_text, "[]");
    assert_eq!(http.seen_urls.lock().expect("urls").len(), 2);

    let err_http = FakeHttp::new(vec![Ok(
        r#"{"success":false,"code":1004,"msg":"sign invalid"}"#.to_owned(),
    )]);
    assert_eq!(
        fetch_devices_as_tinytuya_json(&err_http, &creds, 1_700_000_000_000),
        Err(CloudError::AuthRevoked)
    );
}
