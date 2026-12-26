use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use tuya_domain::fixtures;

fn run(args: impl IntoIterator<Item = String>) -> ExitCode {
    let arg = args.into_iter().nth(1);
    let mut stdout = io::stdout().lock();
    let result = match arg.as_deref() {
        None | Some("--version") => {
            writeln!(stdout, "tuyactl {}", env!("CARGO_PKG_VERSION"))
        }
        Some("--fixtures") => match fixtures::all_devices() {
            Ok(devices) => writeln!(stdout, "synthetic fixtures: {}", devices.len()),
            Err(err) => {
                let _ = writeln!(io::stderr().lock(), "fixture validation failed: {err}");
                return ExitCode::from(1);
            }
        },
        Some(other) => {
            let _ = writeln!(
                io::stderr().lock(),
                "unknown argument {other:?}; supported: --version, --fixtures"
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
    fn fixtures_flag_succeeds_and_unknown_flag_returns_exit_2() {
        assert_eq!(
            run(vec!["tuyactl".to_owned(), "--fixtures".to_owned()]),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(vec!["tuyactl".to_owned(), "--bogus".to_owned()]),
            ExitCode::from(2)
        );
    }
}
