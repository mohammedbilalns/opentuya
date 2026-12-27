//! Optional Tuya Cloud OpenAPI device fetch preview handler (`--features cloud`).

use crate::backend::RealDaemon;
use serde_json::Value;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

#[cfg(feature = "cloud")]
impl RealDaemon {
    /// Fetch devices and local keys using caller-supplied runtime credentials,
    /// returning the same redacted preview payload as `device.import_preview`.
    pub(crate) async fn op_cloud_fetch_preview(&self, req: &IpcRequest) -> Value {
        use crate::backend::{now_ms, ok_frame};
        use serde_json::json;
        use tuya_cloud::{CloudCredentials, CurlOpenApiClient, fetch_devices_as_tinytuya_json};
        use tuya_storage::parse_tinytuya_export;

        let payload = req.payload.as_ref();
        let field = |k: &str| {
            payload
                .and_then(|p| p.get(k))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let (Some(region), Some(client_id), Some(client_secret)) =
            (field("region"), field("client_id"), field("client_secret"))
        else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "region, client_id, and client_secret are required",
            );
        };
        let creds = CloudCredentials {
            region,
            client_id,
            client_secret,
            device_id: field("device_id"),
            uid: field("uid"),
        };
        let ts = u64::try_from(now_ms().max(0)).unwrap_or(0);
        let fetched = tokio::task::spawn_blocking(move || {
            fetch_devices_as_tinytuya_json(&CurlOpenApiClient, &creds, ts)
        })
        .await;
        let raw_json = match fetched {
            Ok(Ok(json_text)) => json_text,
            Ok(Err(err)) => return error_frame(Some(&req.id), ErrorCode::Offline, err.to_string()),
            Err(err) => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::InternalError,
                    format!("cloud fetch task failed: {err}"),
                );
            }
        };
        let batch = match parse_tinytuya_export(&raw_json) {
            Ok(b) => b,
            Err(err) => {
                return error_frame(Some(&req.id), ErrorCode::InvalidValue, err.to_string());
            }
        };
        let preview = batch.preview();
        let entries: Vec<Value> = preview
            .entries
            .iter()
            .map(|e| {
                json!({
                    "index": e.index,
                    "name": e.name,
                    "masked_vendor_id": e.masked_vendor_id,
                    "masked_product_id": e.masked_product_id,
                    "protocol": e.protocol.as_deref().unwrap_or("auto"),
                })
            })
            .collect();
        let issues: Vec<Value> = preview
            .issues
            .iter()
            .map(|i| {
                json!({
                    "index": i.index,
                    "kind": format!("{:?}", i.kind),
                    "masked_vendor_id": i.masked_vendor_id,
                    "detail": i.detail,
                })
            })
            .collect();
        let token = match self
            .with_core(move |core| {
                core.seq += 1;
                let token = format!("imp_{}_{}", now_ms(), core.seq);
                core.pending_imports.insert(token.clone(), batch);
                token
            })
            .await
        {
            Ok(token) => token,
            Err(err) => return error_frame(Some(&req.id), ErrorCode::InternalError, err),
        };
        ok_frame(
            &req.id,
            json!({ "token": token, "entries": entries, "issues": issues }),
        )
    }
}

#[cfg(not(feature = "cloud"))]
impl RealDaemon {
    pub(crate) async fn op_cloud_fetch_preview(&self, req: &IpcRequest) -> Value {
        error_frame(
            Some(&req.id),
            ErrorCode::Unsupported,
            "cloud feature not compiled in tuyad (rebuild with --features cloud)",
        )
    }
}
