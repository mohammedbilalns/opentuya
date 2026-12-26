use crate::backend::{RealDaemon, ok_frame};
use crate::lan;
use serde_json::{Value, json};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_discover(&self, req: &IpcRequest) -> Value {
        let secs = req
            .payload
            .as_ref()
            .and_then(|p| p.get("seconds"))
            .and_then(Value::as_u64)
            .unwrap_or(5);
        match lan::discover_units(secs).await {
            Ok(units) => {
                let items: Vec<Value> = units
                    .into_iter()
                    .map(|u| {
                        json!({
                            "masked_vendor_id": u.masked_vendor_id,
                            "masked_product_id": u.masked_product_id,
                            "addr": u.addr,
                            "protocol": u.protocol,
                        })
                    })
                    .collect();
                ok_frame(&req.id, json!({ "devices": items }))
            }
            Err(err) => error_frame(Some(&req.id), ErrorCode::Offline, err),
        }
    }
}
