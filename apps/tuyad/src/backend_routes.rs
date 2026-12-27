//! Synchronous IPC handlers run exclusively on the database worker.

use crate::backend::DaemonCore;
use crate::{ops_core, ops_extra, ops_inspect};
use serde_json::Value;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

pub(crate) fn handle_database_request(core: &mut DaemonCore, req: &IpcRequest) -> Value {
    match req.op.as_str() {
        "home.create" => ops_core::home_create(core, req),
        "home.rename" => ops_core::home_rename(core, req),
        "prefs.save" => ops_core::prefs_save(core, req),
        "favourite.set" => ops_core::favourite_set(core, req, true),
        "favourite.remove" => ops_core::favourite_set(core, req, false),
        "room.create" => ops_core::room_create(core, req),
        "room.rename" => ops_core::room_rename(core, req),
        "room.remove" => ops_core::room_remove(core, req),
        "channel.assign" => ops_core::channel_assign(core, req),
        "channel.verify" => ops_core::channel_verify(core, req),
        "device.inspect" => ops_inspect::device_inspect(core, req),
        "device.import_preview" => ops_core::device_import_preview(core, req),
        "device.key_rotate" => ops_core::device_key_rotate(core, req),
        "device.remove_preview" => ops_core::device_remove_preview(core, req),
        "device.remove_confirm" => ops_core::device_remove_confirm(core, req),
        "device.update_host" => ops_core::device_update_host(core, req),
        "group.create" => ops_core::group_create(core, req),
        "group.suggest" => ops_core::group_suggest(core, req),
        "profile.inspect" => ops_core::profile_inspect(req),
        "automation.save" => ops_extra::automation_save(core, req),
        "automation.preview" => ops_extra::automation_preview(core, req),
        "automation.pause" => ops_extra::automation_pause(core, req),
        "automation.global_stop" => ops_extra::automation_global_stop(core, req),
        "automation.runs" => ops_extra::automation_runs(core, req),
        "sharing.invite_create" => ops_extra::sharing_invite_create(core, req),
        "sharing.invite_redeem" => ops_extra::sharing_invite_redeem(core, req),
        "sharing.member_revoke" => ops_extra::sharing_member_revoke(core, req),
        "sharing.transfer_ownership" => {
            let response = ops_extra::sharing_transfer_ownership(core, req);
            if response["event"] == "ok" {
                let home = req
                    .home
                    .as_deref()
                    .or_else(|| req.payload.as_ref()?.get("home_id")?.as_str())
                    .unwrap_or(&core.default_home_id)
                    .to_owned();
                core.publish_home(&home);
            }
            response
        }
        "cloud.account_add" => ops_extra::cloud_account_add(core, req),
        "cloud.disconnect" => ops_extra::cloud_disconnect(core, req),
        "backup.create" => ops_extra::backup_create(core, req),
        "backup.restore" => ops_extra::backup_restore(req),
        "diagnostics.export" => ops_extra::diagnostics_export(core, req),
        "audit.list" => ops_extra::audit_list(core, req),
        other => error_frame(
            Some(&req.id),
            ErrorCode::Unsupported,
            format!("unknown op {other:?}"),
        ),
    }
}
