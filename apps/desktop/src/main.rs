//! OpenTuya GTK4/Libadwaita desktop client entrypoint.

#[cfg(feature = "gtk")]
mod gui;

use std::io::{self, Write};
use std::process::ExitCode;
use tuya_desktop::model;

fn main() -> ExitCode {
    let initial = match model::WindowState::from_synthetic_fixtures() {
        Ok(state) => state,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "desktop init failed: {err}");
            return ExitCode::from(1);
        }
    };

    #[cfg(feature = "gtk")]
    {
        let code = gui::run_gtk(initial);
        if code == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    }

    #[cfg(not(feature = "gtk"))]
    {
        let _ = writeln!(
            io::stdout().lock(),
            "tuya-desktop built without --features gtk (channels={}, diagnostics={})",
            initial.channels.len(),
            initial.diagnostics.len()
        );
        ExitCode::SUCCESS
    }
}
