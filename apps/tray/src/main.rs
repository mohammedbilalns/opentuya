//! Standalone tray launcher that degrades cleanly when no tray host exists.

use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use tuya_tray::model::{DEFAULT_LAUNCHER_COMMAND, TrayHostStatus};

fn main() -> ExitCode {
    let has_watcher = env::var_os("TUYA_TRAY_HOST_PRESENT").is_some_and(|v| v == "1");
    let status = TrayHostStatus::detect(has_watcher, DEFAULT_LAUNCHER_COMMAND);
    let mut stdout = io::stdout().lock();
    let res = match status {
        TrayHostStatus::Present => writeln!(stdout, "tuya-tray: tray host detected"),
        TrayHostStatus::Missing { fallback_launcher } => writeln!(
            stdout,
            "tuya-tray: no tray host detected; use launcher {fallback_launcher}"
        ),
    };
    if res.is_err() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
