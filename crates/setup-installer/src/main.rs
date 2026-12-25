use std::env;
use std::process::ExitCode;

use codenova_setup::{parse_args, run_with_bundle, Mode, EXIT_GENERIC_ERROR, USAGE};

fn main() -> ExitCode {
    let opts = match parse_args(env::args().skip(1)) {
        Ok(o) => o,
        Err(err) => {
            eprintln!("error: {}\n\n{USAGE}", err.message);
            return ExitCode::from(err.exit_code);
        }
    };

    if matches!(opts.mode, Mode::Help | Mode::Version | Mode::Uninstall) {
        return match run_with_bundle(std::path::Path::new(""), &opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {}", err.message);
                ExitCode::from(err.exit_code)
            }
        };
    }

    let self_exe = match env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: failed to resolve current executable path: {e}");
            return ExitCode::from(EXIT_GENERIC_ERROR);
        }
    };

    match run_with_bundle(&self_exe, &opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {}", err.message);
            ExitCode::from(err.exit_code)
        }
    }
}
