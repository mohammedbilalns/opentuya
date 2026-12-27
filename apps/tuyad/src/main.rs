mod backend;
mod backend_automation;
mod backend_cloud;
mod backend_discovery;
mod backend_discovery_scan;
mod backend_events;
#[cfg(test)]
mod backend_events_tests;
mod backend_group;
mod backend_probe;
mod backend_resources;
mod backend_routes;
mod backend_status;
#[cfg(test)]
mod backend_tests;
mod backend_write;
mod command_dispatch;
mod command_request;
#[cfg(test)]
mod command_tests;
mod dp_observe;
mod dp_write;
mod lan;
mod lan_batch_write;
mod lan_confirm;
#[cfg(test)]
mod lan_group_tests;
mod lan_session;
mod lan_slot;
mod lan_write;
mod maintenance;
mod metrics;
mod ops_core;
mod ops_extra;
mod ops_inspect;
mod snapshot_cache;

use backend::{RealDaemon, compiled_features};
use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tuya_domain::fixtures;
use tuya_ipc::{
    IpcState, bind_private_socket, current_uid, default_socket_path, serve_handler_listener,
    serve_listener,
};
use tuya_storage::OsSecretStore;

fn feature_summary() -> String {
    let features = compiled_features();
    if features.is_empty() {
        "none".to_owned()
    } else {
        features.join(",")
    }
}

fn generate_instance_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("inst_{}_{nanos}", std::process::id())
}

async fn serve_real(socket_path: PathBuf, db_path: Option<PathBuf>) -> Result<(), String> {
    // The packaged systemd service stops the daemon with SIGTERM.
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|err| format!("SIGTERM handler setup failed: {err}"))?;
    let daemon = tokio::task::spawn_blocking(move || match db_path {
        Some(path) => RealDaemon::open_at(&path, Arc::new(OsSecretStore)),
        None => RealDaemon::open_xdg(),
    })
    .await
    .map_err(|err| format!("daemon startup failed: {err}"))??;
    let uid = current_uid().map_err(|e| format!("failed to determine process UID: {e}"))?;
    let listener = bind_private_socket(&socket_path)
        .map_err(|e| format!("failed to bind socket {}: {e}", socket_path.display()))?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let _ = writeln!(
        io::stderr().lock(),
        "tuyad listening on {} (features: {})",
        socket_path.display(),
        feature_summary()
    );

    let maintenance_task = tokio::spawn(maintenance::run(daemon.clone(), shutdown_rx.clone()));
    let mut server = tokio::spawn(serve_handler_listener(
        listener,
        Arc::new(daemon.clone()),
        uid,
        shutdown_rx,
    ));
    let finished = tokio::select! {
        result = &mut server => Some(result),
        _ = tokio::signal::ctrl_c() => None,
        _ = terminate.recv() => None,
    };
    let _ = shutdown_tx.send(true);
    let outcome = match finished {
        Some(result) => result,
        None => server.await,
    };
    let _ = std::fs::remove_file(&socket_path);
    maintenance_task
        .await
        .map_err(|err| format!("maintenance failed: {err}"))?;
    tokio::task::spawn_blocking(move || drop(daemon))
        .await
        .map_err(|err| format!("worker shutdown failed: {err}"))?;
    outcome
        .map_err(|err| format!("IPC server failed: {err}"))?
        .map_err(|err| format!("IPC listener failed: {err}"))
}

async fn serve_fixtures(socket_path: PathBuf) -> Result<(), String> {
    let uid = current_uid().map_err(|e| format!("failed to determine process UID: {e}"))?;
    let listener = bind_private_socket(&socket_path)
        .map_err(|e| format!("failed to bind socket {}: {e}", socket_path.display()))?;
    let state = Arc::new(Mutex::new(IpcState::with_synthetic_fixtures(
        generate_instance_id(),
    )?));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let _ = writeln!(
        io::stderr().lock(),
        "tuyad listening on {} (fake adapter, features: {})",
        socket_path.display(),
        feature_summary()
    );

    let server_task = tokio::spawn(serve_listener(listener, state, uid, shutdown_rx));
    let _ = tokio::signal::ctrl_c().await;
    let _ = shutdown_tx.send(true);
    let _ = server_task.await;
    let _ = std::fs::remove_file(&socket_path);
    Ok(())
}

fn parse_daemon_args(args: &[String]) -> Result<(PathBuf, Option<PathBuf>), String> {
    let mut socket: Option<PathBuf> = None;
    let mut db: Option<PathBuf> = None;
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
            "--db" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| "missing value for --db".to_owned())?;
                db = Some(PathBuf::from(value));
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        idx += 1;
    }
    let resolved_socket = match socket {
        Some(path) => path,
        None => default_socket_path().map_err(|e| format!("failed to resolve socket path: {e}"))?,
    };
    Ok((resolved_socket, db))
}

fn run_sync(args: &[String]) -> ExitCode {
    let mut stdout = io::stdout().lock();
    let result = match args.get(1).map(String::as_str) {
        Some("--version") => writeln!(
            stdout,
            "tuyad {} (optional features: {})",
            env!("CARGO_PKG_VERSION"),
            feature_summary()
        ),
        Some("--check") => match fixtures::all_devices() {
            Ok(devices) => writeln!(
                stdout,
                "tuyad core ok: {} synthetic fixtures loaded (features: {})",
                devices.len(),
                feature_summary()
            ),
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "fixture validation failed: {err}");
                return ExitCode::from(1);
            }
        },
        Some(other) => {
            let _ = writeln!(
                io::stderr().lock(),
                "unknown argument {other:?}; supported: [--socket PATH] [--db PATH], --serve-fixtures [--socket PATH], --version, --check"
            );
            return ExitCode::from(2);
        }
        None => return ExitCode::SUCCESS,
    };
    if result.is_err() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version") | Some("--check") => run_sync(&args),
        Some("--serve-fixtures") => {
            let (socket, _) = match parse_daemon_args(&args[2..]) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = writeln!(io::stderr().lock(), "error: {err}");
                    return ExitCode::from(2);
                }
            };
            match serve_fixtures(socket).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(io::stderr().lock(), "error: {err}");
                    ExitCode::from(1)
                }
            }
        }
        Some(other) if !matches!(other, "--socket" | "--db") => run_sync(&args),
        _ => {
            let (socket, db) = match parse_daemon_args(&args[1..]) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = writeln!(io::stderr().lock(), "error: {err}");
                    return ExitCode::from(2);
                }
            };
            match serve_real(socket, db).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    let _ = writeln!(io::stderr().lock(), "error: {err}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_compiled_optional_features() {
        let features = compiled_features();
        assert_eq!(features.contains(&"desktop"), cfg!(feature = "desktop"));
        assert_eq!(features.contains(&"sharing"), cfg!(feature = "sharing"));
        assert_eq!(features.contains(&"cloud"), cfg!(feature = "cloud"));
    }

    #[test]
    fn check_flag_succeeds() {
        let args = vec!["tuyad".to_owned(), "--check".to_owned()];
        assert_eq!(run_sync(&args), ExitCode::SUCCESS);
    }
}
