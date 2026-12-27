//! Optional Tuya Cloud OpenAPI v2.0 device and local-key fetch client.
//!
//! Uses caller-supplied developer credentials at runtime only (never baked into
//! binaries, logged, or persisted in SQLite). Uses system `curl` with headers
//! passed over stdin (`--config -`) so secrets never appear in process args.

use crate::account::CloudError;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::fmt;
use std::io::Write;
use std::process::{Command, Stdio};

type HmacSha256 = Hmac<Sha256>;

/// SHA-256 hex digest of an empty HTTP request body.
pub const EMPTY_BODY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Supported Tuya IoT Platform regional API endpoints.
pub fn region_endpoint(region: &str) -> Result<&'static str, CloudError> {
    match region.trim().to_ascii_lowercase().as_str() {
        "in" | "india" => Ok("https://openapi.tuyain.com"),
        "eu" | "europe" => Ok("https://openapi.tuyaeu.com"),
        "eu-w" | "weaz" | "europe-west" => Ok("https://openapi-weaz.tuyaeu.com"),
        "us" | "america" | "us-w" => Ok("https://openapi.tuyaus.com"),
        "us-e" | "ueaz" | "us-east" => Ok("https://openapi-ueaz.tuyaus.com"),
        "cn" | "china" => Ok("https://openapi.tuyacn.com"),
        "sg" | "singapore" => Ok("https://openapi-sg.iotbing.com"),
        other => Err(CloudError::RegionalRestriction(format!(
            "unsupported Tuya region '{other}' (expected IN, EU, EU-W, US, US-E, CN, or SG)"
        ))),
    }
}

/// Caller-supplied runtime credentials for one Tuya Cloud sync call.
#[derive(Clone)]
pub struct CloudCredentials {
    pub region: String,
    pub client_id: String,
    pub client_secret: String,
    pub device_id: Option<String>,
    pub uid: Option<String>,
}

impl fmt::Debug for CloudCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudCredentials")
            .field("region", &self.region)
            .field("client_id", &"[REDACTED]")
            .field("client_secret", &"[REDACTED]")
            .field("has_device_id", &self.device_id.is_some())
            .field("has_uid", &self.uid.is_some())
            .finish()
    }
}

/// Substitution boundary for signed OpenAPI GET requests.
pub trait OpenApiHttp {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> Result<String, CloudError>;
}

/// System `curl` implementation passing all headers via stdin config (no secrets in argv).
#[derive(Debug, Default)]
pub struct CurlOpenApiClient;

impl OpenApiHttp for CurlOpenApiClient {
    fn get(&self, url: &str, headers: &[(&str, String)]) -> Result<String, CloudError> {
        if !url.starts_with("https://") || url.chars().any(char::is_control) {
            return Err(CloudError::Outage("invalid OpenAPI URL".to_owned()));
        }
        let mut config = format!("url = \"{}\"\n", escape_curl_config(url));
        for (name, value) in headers {
            if name.chars().any(char::is_control) || value.chars().any(char::is_control) {
                return Err(CloudError::Outage("invalid HTTP header value".to_owned()));
            }
            config.push_str(&format!(
                "header = \"{}: {}\"\n",
                escape_curl_config(name),
                escape_curl_config(value)
            ));
        }
        let mut child = Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--max-time",
                "15",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CloudError::Outage(format!("failed to invoke curl: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(config.as_bytes())
                .map_err(|e| CloudError::Outage(format!("failed to send request config: {e}")))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|e| CloudError::Outage(format!("curl failed: {e}")))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(CloudError::Outage(format!(
                "OpenAPI request failed: {}",
                err.trim()
            )));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| CloudError::Outage("OpenAPI response was not valid UTF-8".to_owned()))
    }
}

fn escape_curl_config(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Compute the Tuya OpenAPI v2.0 uppercase HMAC-SHA256 signature for a GET request.
pub fn sign_get_request(
    client_id: &str,
    secret: &str,
    access_token: Option<&str>,
    timestamp_ms: u64,
    path_and_query: &str,
) -> Result<String, CloudError> {
    let string_to_sign = format!("GET\n{EMPTY_BODY_SHA256}\n\n{path_and_query}");
    let payload = match access_token {
        Some(tok) => format!("{client_id}{tok}{timestamp_ms}{string_to_sign}"),
        None => format!("{client_id}{timestamp_ms}{string_to_sign}"),
    };
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|_| CloudError::Outage("invalid HMAC key".to_owned()))?;
    mac.update(payload.as_bytes());
    let digest = mac.finalize().into_bytes();
    Ok(hex::encode_upper(digest))
}

fn signed_get_json(
    http: &dyn OpenApiHttp,
    endpoint: &str,
    creds: &CloudCredentials,
    access_token: Option<&str>,
    timestamp_ms: u64,
    path_and_query: &str,
) -> Result<Value, CloudError> {
    let client_id = creds.client_id.trim();
    let client_secret = creds.client_secret.trim();
    let sign = sign_get_request(
        client_id,
        client_secret,
        access_token,
        timestamp_ms,
        path_and_query,
    )?;
    let mut headers = vec![
        ("client_id", client_id.to_owned()),
        ("sign", sign),
        ("t", timestamp_ms.to_string()),
        ("sign_method", "HMAC-SHA256".to_owned()),
    ];
    if let Some(tok) = access_token {
        headers.push(("access_token", tok.to_owned()));
    }
    let url = format!("{endpoint}{path_and_query}");
    let raw = http.get(&url, &headers)?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| CloudError::Outage(format!("invalid OpenAPI JSON: {e}")))?;
    if parsed.get("success").and_then(Value::as_bool) != Some(true) {
        let code = parsed.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let msg = parsed
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("unknown Tuya OpenAPI error");
        return Err(if matches!(code, 1004 | 1010 | 1011 | 1012 | 1106) {
            CloudError::AuthRevoked
        } else {
            CloudError::Outage(format!("Tuya OpenAPI error {code}: {msg}"))
        });
    }
    parsed
        .get("result")
        .cloned()
        .ok_or_else(|| CloudError::Outage("OpenAPI response missing result field".to_owned()))
}

fn validate_id_segment(raw: &str, label: &str) -> Result<String, CloudError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(CloudError::Outage(format!("invalid {label} format")));
    }
    Ok(trimmed.to_owned())
}

/// Fetch devices (including `local_key`) from Tuya Cloud as a TinyTuya-compatible JSON array.
///
/// The returned JSON is intended strictly for immediate consumption by
/// `tuya_storage::parse_tinytuya_export` inside `tuyad`; never log or return it over IPC.
pub fn fetch_devices_as_tinytuya_json(
    http: &dyn OpenApiHttp,
    creds: &CloudCredentials,
    timestamp_ms: u64,
) -> Result<String, CloudError> {
    let endpoint = region_endpoint(&creds.region)?;
    let client_id = creds.client_id.trim();
    let client_secret = creds.client_secret.trim();
    if client_id.is_empty() || client_secret.is_empty() {
        return Err(CloudError::Outage(
            "client_id and client_secret are required".to_owned(),
        ));
    }
    let direct_uid = creds
        .uid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let anchor_device = creds
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if direct_uid.is_none() && anchor_device.is_none() {
        return Err(CloudError::Outage(
            "enter either a Smart Life device ID or a user UID".to_owned(),
        ));
    }

    let token_res = signed_get_json(
        http,
        endpoint,
        creds,
        None,
        timestamp_ms,
        "/v1.0/token?grant_type=1",
    )?;
    let access_token = token_res
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CloudError::Outage("token response missing access_token".to_owned()))?;

    let uid = match direct_uid {
        Some(u) => validate_id_segment(u, "uid")?,
        None => {
            let dev_id = validate_id_segment(anchor_device.unwrap_or_default(), "device_id")?;
            let dev_res = signed_get_json(
                http,
                endpoint,
                creds,
                Some(access_token),
                timestamp_ms,
                &format!("/v1.0/devices/{dev_id}"),
            )?;
            let resolved = dev_res
                .get("uid")
                .and_then(Value::as_str)
                .ok_or_else(|| CloudError::Outage("device lookup missing uid".to_owned()))?;
            validate_id_segment(resolved, "uid")?
        }
    };

    let list_res = signed_get_json(
        http,
        endpoint,
        creds,
        Some(access_token),
        timestamp_ms,
        &format!("/v1.0/users/{uid}/devices"),
    )?;
    let devices = list_res
        .as_array()
        .ok_or_else(|| CloudError::Outage("device list response was not an array".to_owned()))?;

    // Omit Tuya's `ip` field because OpenAPI returns the public WAN IP;
    // local LAN discovery resolves the device's real private IP after enrollment.
    let mapped: Vec<Value> = devices
        .iter()
        .map(|d| {
            json!({
                "id": d.get("id").and_then(Value::as_str),
                "name": d.get("name").and_then(Value::as_str),
                "key": d.get("local_key").and_then(Value::as_str),
                "productKey": d.get("product_id").and_then(Value::as_str),
            })
        })
        .collect();
    serde_json::to_string(&mapped)
        .map_err(|e| CloudError::Outage(format!("failed to serialize devices: {e}")))
}
