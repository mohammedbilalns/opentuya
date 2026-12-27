use crate::backend::{RealDaemon, error_with_id};
use crate::command_request::{CommandRequest, CommandTarget};
use serde_json::Value;
use tuya_domain::ChannelId;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_channel_set(&self, req: &IpcRequest) -> Value {
        let Some(channel) = req.channel.as_deref() else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "channel is required",
            );
        };
        let channel = match ChannelId::new(channel) {
            Ok(channel) => channel,
            Err(err) => {
                return error_frame(Some(&req.id), ErrorCode::InvalidValue, err.to_string());
            }
        };
        self.op_write(req, CommandTarget::Channel(channel)).await
    }

    pub(crate) async fn op_write(&self, req: &IpcRequest, target: CommandTarget) -> Value {
        let request = match CommandRequest::parse(req, target) {
            Ok(request) => request,
            Err(err) => return error_with_id(&req.id, err),
        };
        match self.execute_command(request).await {
            Ok(response) => response,
            Err(err) => error_with_id(&req.id, err),
        }
    }
}
