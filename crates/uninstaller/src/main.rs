use std::env;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use codenova_common::version::CODENOVA_VERSION;
use codenova_uninstaller::{confirm_uninstall, default_install_prefix, uninstall_prefix};

const USAGE: &str = "\
Usage: codenova-uninstall [options]

Options:
  --prefix <dir>    Installation prefix to uninstall (default: inferred or ~/.local/share/codenova)
  --yes, --silent   Do not prompt for confirmation
  --purge-config    Also remove ~/.config/codenova ($XDG_CONFIG_HOME/codenova)
  --version         Print version and exit
  -h, --help        Show this help message
";

#[derive(Debug, Default)]
struct Args {
    prefix: Option<PathBuf>,
    yes: bool,
    purge_config: bool,
}

fn infer_prefix() -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            if bin_dir.file_name().and_then(|n| n.to_str()) == Some("bin") {
                if let Some(prefix) = bin_dir.parent() {
                    if prefix
                        .join("share")
                        .join("codenova")
                        .join("manifest.json")
                        .is_file()
                    {
                        return Some(prefix.to_path_buf());
                    }
                }
            }
        }
    }
    default_install_prefix()
}

fn parse_args<I>(iter: I) -> Result<Option<(Args, bool)>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = Args::default();
    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--version" | "-V" => return Ok(Some((args, true))),
            "--yes" | "--silent" => args.yes = true,
            "--purge-config" => args.purge_config = true,
            "--prefix" => {
                let val = it.next().ok_or("--prefix requires a directory argument")?;
                args.prefix = Some(PathBuf::from(val));
            }
            other if other.starts_with("--prefix=") => {
                args.prefix = Some(PathBuf::from(&other["--prefix=".len()..]));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Some((args, false)))
}

fn main() -> ExitCode {
    let (args, show_version) = match parse_args(env::args().skip(1)) {
        Ok(Some(res)) => res,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(msg) => {
            eprintln!("error: {msg}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    if show_version {
        println!("CodeNova Uninstaller {CODENOVA_VERSION}");
        return ExitCode::SUCCESS;
    }

    let Some(prefix) = args.prefix.or_else(infer_prefix) else {
        eprintln!("error: could not determine install prefix; pass --prefix <dir>");
        return ExitCode::FAILURE;
    };

    if !args.yes && std::io::stdin().is_terminal() && !confirm_uninstall(&prefix, args.purge_config)
    {
        println!("Uninstall cancelled.");
        return ExitCode::from(5);
    }

    match uninstall_prefix(&prefix, args.purge_config) {
        Ok(report) => {
            println!(
                "Uninstalled CodeNova from {} ({} files, {} symlinks, {} desktop entries, {} empty dirs removed{}).",
                prefix.display(),
                report.files_removed,
                report.symlinks_removed,
                report.desktop_files_removed,
                report.dirs_removed,
                if report.config_purged {
                    ", config purged"
                } else {
                    ""
                }
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(err.exit_code)
        }
    }
}
