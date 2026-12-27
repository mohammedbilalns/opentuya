//! OpenTuya GTK4/Libadwaita desktop client entrypoint (connects live to `tuyad`, zero demo data).

#[cfg(feature = "gtk")]
mod gui;
#[cfg(feature = "gtk")]
mod gui_admin;
#[cfg(feature = "gtk")]
mod gui_automation;
#[cfg(feature = "gtk")]
mod gui_automation_row;
#[cfg(feature = "gtk")]
mod gui_backup;
#[cfg(feature = "gtk")]
mod gui_cloud_import;
#[cfg(feature = "gtk")]
mod gui_device_actions;
#[cfg(feature = "gtk")]
mod gui_device_row;
#[cfg(feature = "gtk")]
mod gui_devices;
#[cfg(feature = "gtk")]
mod gui_diagnostics;
#[cfg(feature = "gtk")]
mod gui_format;
#[cfg(feature = "gtk")]
mod gui_groups;
#[cfg(feature = "gtk")]
mod gui_helpers;
#[cfg(feature = "gtk")]
mod gui_home;
#[cfg(feature = "gtk")]
mod gui_import;
#[cfg(feature = "gtk")]
mod gui_ipc;
#[cfg(feature = "gtk")]
mod gui_members;
#[cfg(feature = "gtk")]
mod gui_pages;
#[cfg(feature = "gtk")]
mod gui_refresh;
#[cfg(feature = "gtk")]
mod gui_rooms;
#[cfg(feature = "gtk")]
mod gui_settings;
#[cfg(feature = "gtk")]
mod gui_setup;
#[cfg(feature = "gtk")]
mod gui_sharing;
#[cfg(feature = "gtk")]
mod gui_shell;
#[cfg(feature = "gtk")]
mod gui_snapshot;
#[cfg(feature = "gtk")]
mod gui_subscription;
#[cfg(feature = "gtk")]
mod gui_switch_grid;
#[cfg(feature = "gtk")]
mod gui_switch_tile;
#[cfg(feature = "gtk")]
mod gui_theme;

use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use tuya_desktop::ipc_client::DesktopIpcClient;

fn parse_socket_arg() -> Result<Option<PathBuf>, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut socket = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--socket" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| "missing value for --socket".to_owned())?;
                socket = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                let _ = writeln!(io::stdout().lock(), "usage: tuya-desktop [--socket PATH]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        idx += 1;
    }
    Ok(socket)
}

fn main() -> ExitCode {
    let socket = match parse_socket_arg() {
        Ok(s) => s,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            return ExitCode::from(2);
        }
    };
    let client = match DesktopIpcClient::new(socket) {
        Ok(c) => c,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "desktop init failed: {err}");
            return ExitCode::from(1);
        }
    };

    #[cfg(feature = "gtk")]
    {
        if gui_shell::run_gtk(client) == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    }

    #[cfg(not(feature = "gtk"))]
    {
        match client.snapshot(None) {
            Ok(snap) => {
                let dev_count = snap
                    .get("devices")
                    .and_then(|v| v.as_array())
                    .map_or(0, Vec::len);
                let _ = writeln!(
                    io::stdout().lock(),
                    "tuya-desktop built without --features gtk (connected to tuyad; devices={dev_count})"
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(
                    io::stderr().lock(),
                    "tuya-desktop built without --features gtk (tuyad offline: {err})"
                );
                ExitCode::from(1)
            }
        }
    }
}
