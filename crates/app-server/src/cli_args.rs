use std::path::PathBuf;

use codenova_common::version::{CODENOVA_NAME, CODENOVA_VERSION};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub target: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub ready_file: Option<PathBuf>,
    pub port: u16,
    pub version: bool,
    pub help: bool,
    pub doctor: bool,
    pub json: bool,
    pub no_browser: bool,
    pub no_auto_exit: bool,
}

pub fn usage_text() -> String {
    format!(
        "{CODENOVA_NAME} {CODENOVA_VERSION} — Windows-first Cross-Platform C++ IDE\n\
\n\
USAGE:\n\
    codenova [OPTIONS] [dir|file]\n\
\n\
OPTIONS:\n\
    --workspace <dir>     Initial workspace directory\n\
    --config-dir <dir>    Override config directory (%APPDATA%\\CodeNova / ~/.config/codenova)\n\
    --port <N>            TCP port on 127.0.0.1 (0 = ephemeral OS-assigned)\n\
    --ready-file <path>   Atomically write server readiness JSON once listening\n\
    --no-browser          Run HTTP/WS server without opening a browser window\n\
    --no-auto-exit        Disable idle browser-heartbeat auto-shutdown\n\
    --doctor              Print C++ toolchain detection report and exit\n\
    --json                Output --doctor report as JSON\n\
    --version, -V         Print version and exit\n\
    --help, -h            Print this help message and exit\n"
    )
}

pub fn parse_args<I, S>(iter: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = CliArgs::default();
    let mut it = iter.into_iter().map(Into::into);
    let mut positional_only = false;

    while let Some(arg) = it.next() {
        if positional_only {
            set_target(&mut args, arg)?;
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        match arg.as_str() {
            "--version" | "-V" => args.version = true,
            "--help" | "-h" => args.help = true,
            "--doctor" => args.doctor = true,
            "--json" => args.json = true,
            "--no-browser" => args.no_browser = true,
            "--no-auto-exit" => args.no_auto_exit = true,
            "--port" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --port".to_string())?;
                args.port = parse_port(&val)?;
            }
            "--ready-file" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --ready-file".to_string())?;
                args.ready_file = Some(non_empty_path("--ready-file", val)?);
            }
            "--workspace" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --workspace".to_string())?;
                args.workspace = Some(non_empty_path("--workspace", val)?);
            }
            "--config-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --config-dir".to_string())?;
                args.config_dir = Some(non_empty_path("--config-dir", val)?);
            }
            _ => {
                if let Some(val) = arg.strip_prefix("--port=") {
                    args.port = parse_port(val)?;
                } else if let Some(val) = arg.strip_prefix("--ready-file=") {
                    args.ready_file = Some(non_empty_path("--ready-file", val.to_string())?);
                } else if let Some(val) = arg.strip_prefix("--workspace=") {
                    args.workspace = Some(non_empty_path("--workspace", val.to_string())?);
                } else if let Some(val) = arg.strip_prefix("--config-dir=") {
                    args.config_dir = Some(non_empty_path("--config-dir", val.to_string())?);
                } else if arg.starts_with('-') {
                    return Err(format!("unknown option: {arg}"));
                } else {
                    set_target(&mut args, arg)?;
                }
            }
        }
    }

    Ok(args)
}

fn set_target(args: &mut CliArgs, raw: String) -> Result<(), String> {
    if args.target.is_some() {
        return Err(format!("unexpected extra positional argument: {raw}"));
    }
    args.target = Some(PathBuf::from(raw));
    Ok(())
}

fn parse_port(raw: &str) -> Result<u16, String> {
    raw.parse::<u16>()
        .map_err(|_| format!("invalid --port value (expected 0..=65535): {raw}"))
}

fn non_empty_path(flag: &str, raw: String) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err(format!("empty value for {flag}"));
    }
    Ok(PathBuf::from(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_documented_flags_and_equals_forms() {
        let parsed = parse_args([
            "--workspace",
            "/tmp/ws",
            "--config-dir=/tmp/cfg",
            "--ready-file",
            "/tmp/ready.json",
            "--port=8080",
            "--no-browser",
            "--no-auto-exit",
            "--doctor",
            "--json",
            "main.cpp",
        ])
        .unwrap();
        assert_eq!(parsed.workspace, Some(PathBuf::from("/tmp/ws")));
        assert_eq!(parsed.config_dir, Some(PathBuf::from("/tmp/cfg")));
        assert_eq!(parsed.ready_file, Some(PathBuf::from("/tmp/ready.json")));
        assert_eq!(parsed.port, 8080);
        assert!(parsed.no_browser);
        assert!(parsed.no_auto_exit);
        assert!(parsed.doctor);
        assert!(parsed.json);
        assert_eq!(parsed.target, Some(PathBuf::from("main.cpp")));
    }

    #[test]
    fn rejects_unknown_flags_and_bad_ports() {
        assert!(parse_args(["--bogus"]).is_err());
        assert!(parse_args(["--port", "99999"]).is_err());
        assert!(parse_args(["--port"]).is_err());
        assert!(parse_args(["a", "b"]).is_err());
        assert!(parse_args(["--workspace="]).is_err());
    }
}
