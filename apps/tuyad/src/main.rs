use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tuya_domain::fixtures;
use tuya_ipc::{IpcState, bind_private_socket, current_uid, default_socket_path, serve_listener};

fn enabled_features() -> Vec<&'static str> {
    let mut features = Vec::new();
    if cfg!(feature = "desktop") {
        features.push("desktop");
    }
    if cfg!(feature = "sharing") {
        features.push("sharing");
    }
    if cfg!(feature = "cloud") {
        features.push("cloud");
    }
    features
}

fn feature_summary() -> String {
    let features = enabled_features();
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

fn parse_serve_socket(args: &[String]) -> Result<PathBuf, String> {
    let mut socket: Option<PathBuf> = None;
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
            other => return Err(format!("unknown argument {other:?}")),
        }
        idx += 1;
    }
    match socket {
        Some(path) => Ok(path),
        None => default_socket_path().map_err(|e| format!("failed to resolve socket path: {e}")),
    }
}

fn run_sync(args: &[String]) -> ExitCode {
    let mut stdout = io::stdout().lock();
    let result = match args.get(1).map(String::as_str) {
        None | Some("--version") => writeln!(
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
                "unknown argument {other:?}; supported: --version, --check, --serve-fixtures [--socket PATH]"
            );
            return ExitCode::from(2);
        }
    };
    if result.is_err() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--serve-fixtures") {
        let socket = match parse_serve_socket(&args[2..]) {
            Ok(path) => path,
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "error: {err}");
                return ExitCode::from(2);
            }
        };
        return match serve_fixtures(socket).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "error: {err}");
                ExitCode::from(1)
            }
        };
    }
    run_sync(&args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_compiled_optional_features() {
        let features = enabled_features();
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
