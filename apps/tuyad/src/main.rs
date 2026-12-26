use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use tuya_domain::fixtures;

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

fn run(args: impl IntoIterator<Item = String>) -> ExitCode {
    let arg = args.into_iter().nth(1);
    let mut stdout = io::stdout().lock();
    let result = match arg.as_deref() {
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
                "unknown argument {other:?}; supported: --version, --check"
            );
            return ExitCode::from(2);
        }
    };
    if result.is_err() {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    run(env::args())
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
        assert_eq!(run(args), ExitCode::SUCCESS);
    }
}
