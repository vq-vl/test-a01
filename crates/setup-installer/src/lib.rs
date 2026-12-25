use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use codenova_common::archive::{extract_tar_gz_reader, ExtractedFile};
use codenova_common::crypto::random_token_hex;
use codenova_common::error::CommonError;
use codenova_common::fs_safe::{atomic_write_file, ensure_dir, resolve_contained_path};
use codenova_common::process::{run_command, ProcessOptions};
use codenova_common::schemas::{InstallManifest, ManifestFile};
use codenova_common::trailer::{read_and_verify_trailer, InstallerTrailer};
use codenova_common::version::{CODENOVA_APP_ID, CODENOVA_NAME, CODENOVA_VERSION};
use codenova_uninstaller::{default_install_prefix, uninstall_prefix};

pub const MAX_EXTRACT_BYTES: u64 = 512 * 1024 * 1024;
pub const EXIT_OK: u8 = 0;
pub const EXIT_GENERIC_ERROR: u8 = 1;
pub const EXIT_INVALID_ARGS: u8 = 2;
pub const EXIT_INTEGRITY_ERROR: u8 = 3;
pub const EXIT_IO_EXTRACT_ERROR: u8 = 4;
pub const EXIT_CANCELLED: u8 = 5;

const LINUX_TARGET_TRIPLE: &str = "x86_64-unknown-linux-gnu";

const FALLBACK_DESKTOP_TEMPLATE: &str = "\
[Desktop Entry]
Type=Application
Version=1.0
Name=CodeNova
GenericName=C++ IDE
Comment=CodeNova v@VERSION@ — Lightweight Rust-powered desktop IDE for C++
Exec=@EXEC@ %F
TryExec=@TRY_EXEC@
Path=@PREFIX@
Icon=@ICON@
Terminal=false
Categories=Development;IDE;
MimeType=text/x-c++src;text/x-c++hdr;text/x-csrc;text/x-chdr;text/x-cmake;text/plain;
StartupWMClass=CodeNova
StartupNotify=true
Keywords=code;editor;ide;cpp;c++;rust;clangd;gdb;
";

pub const USAGE: &str = "\
Usage: codenova-setup [options]

CodeNova self-extracting installer (Linux x86_64 companion deliverable).

Options:
  --silent, --yes       Non-interactive installation
  --cli                 Interactive CLI installation wizard
  --gui                 GUI wizard via zenity/kdialog (falls back to CLI if headless)
  --prefix <dir>        Installation prefix (default: $HOME/.local/share/codenova)
  --no-desktop          Do not install ~/.local/share/applications/codenova.desktop
  --no-bin-link         Do not create ~/.local/bin/codenova symlink
  --no-launch           Do not launch CodeNova after installation
  --install-deps        Check and install/print recommended C++ apt dependencies
  --verify              Verify embedded trailer and SHA-256 without creating files
  --extract-only <dir>  Verify integrity, then extract raw payload to <dir>
  --dry-run             Verify integrity and print planned actions without writing files
  --uninstall           Uninstall CodeNova from --prefix (preserves user config)
  --purge-config        With --uninstall, also remove ~/.config/codenova
  --version             Print version and exit
  -h, --help            Show this help message

Exit codes:
  0  Success
  1  Generic error or missing uninstall target
  2  Invalid CLI arguments
  3  Integrity / trailer / SHA-256 verification failure
  4  Permission, disk, or extraction error
  5  Cancelled by user
";

#[derive(Debug)]
pub struct InstallerError {
    pub exit_code: u8,
    pub message: String,
}

impl InstallerError {
    pub fn new(exit_code: u8, message: impl Into<String>) -> Self {
        Self {
            exit_code,
            message: message.into(),
        }
    }
}

impl fmt::Display for InstallerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InstallerError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Silent,
    Cli,
    Gui,
    Verify,
    ExtractOnly,
    DryRun,
    Uninstall,
    Version,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub mode: Mode,
    pub prefix: Option<PathBuf>,
    pub extract_dir: Option<PathBuf>,
    pub no_desktop: bool,
    pub no_bin_link: bool,
    pub no_launch: bool,
    pub install_deps: bool,
    pub purge_config: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            prefix: None,
            extract_dir: None,
            no_desktop: false,
            no_bin_link: false,
            no_launch: false,
            install_deps: false,
            purge_config: false,
        }
    }
}

fn require_value(
    it: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, InstallerError> {
    let val = it.next().ok_or_else(|| {
        InstallerError::new(EXIT_INVALID_ARGS, format!("{flag} requires a value"))
    })?;
    if val.is_empty() {
        return Err(InstallerError::new(
            EXIT_INVALID_ARGS,
            format!("{flag} value must not be empty"),
        ));
    }
    Ok(val)
}

pub fn parse_args<I>(iter: I) -> Result<CliOptions, InstallerError>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut it = iter.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                opts.mode = Mode::Help;
                return Ok(opts);
            }
            "--version" | "-V" => {
                opts.mode = Mode::Version;
                return Ok(opts);
            }
            "--silent" | "--yes" => {
                if opts.mode != Mode::Uninstall {
                    opts.mode = Mode::Silent;
                }
            }
            "--cli" => opts.mode = Mode::Cli,
            "--gui" => opts.mode = Mode::Gui,
            "--verify" => opts.mode = Mode::Verify,
            "--dry-run" => opts.mode = Mode::DryRun,
            "--uninstall" => opts.mode = Mode::Uninstall,
            "--no-desktop" => opts.no_desktop = true,
            "--no-bin-link" => opts.no_bin_link = true,
            "--no-launch" => opts.no_launch = true,
            "--install-deps" => opts.install_deps = true,
            "--purge-config" => opts.purge_config = true,
            "--prefix" => {
                let val = require_value(&mut it, "--prefix")?;
                opts.prefix = Some(PathBuf::from(val));
            }
            other if other.starts_with("--prefix=") => {
                let val = &other["--prefix=".len()..];
                if val.is_empty() {
                    return Err(InstallerError::new(
                        EXIT_INVALID_ARGS,
                        "--prefix value must not be empty",
                    ));
                }
                opts.prefix = Some(PathBuf::from(val));
            }
            "--extract-only" => {
                let val = require_value(&mut it, "--extract-only")?;
                opts.extract_dir = Some(PathBuf::from(val));
                opts.mode = Mode::ExtractOnly;
            }
            other if other.starts_with("--extract-only=") => {
                let val = &other["--extract-only=".len()..];
                if val.is_empty() {
                    return Err(InstallerError::new(
                        EXIT_INVALID_ARGS,
                        "--extract-only value must not be empty",
                    ));
                }
                opts.extract_dir = Some(PathBuf::from(val));
                opts.mode = Mode::ExtractOnly;
            }
            other => {
                return Err(InstallerError::new(
                    EXIT_INVALID_ARGS,
                    format!("unknown argument: {other}"),
                ));
            }
        }
    }

    if opts.mode == Mode::ExtractOnly && opts.extract_dir.is_none() {
        return Err(InstallerError::new(
            EXIT_INVALID_ARGS,
            "--extract-only requires a destination directory",
        ));
    }

    Ok(opts)
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create_in(parent: &Path) -> Result<Self, InstallerError> {
        let pid = std::process::id();
        for _ in 0..16 {
            let tok = random_token_hex(8)
                .map_err(|e| InstallerError::new(EXIT_IO_EXTRACT_ERROR, e.to_string()))?;
            let path = parent.join(format!(".codenova-stage-{pid}-{tok}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(InstallerError::new(
                        EXIT_IO_EXTRACT_ERROR,
                        format!("failed to create staging dir {}: {e}", path.display()),
                    ));
                }
            }
        }
        Err(InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            "exhausted unique staging directory names",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn absolutize(path: &Path) -> Result<PathBuf, InstallerError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        env::current_dir().map(|cwd| cwd.join(path)).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("cannot determine current directory: {e}"),
            )
        })
    }
}

fn resolve_prefix(opts: &CliOptions) -> Result<PathBuf, InstallerError> {
    let raw = match &opts.prefix {
        Some(p) => p.clone(),
        None => default_install_prefix().ok_or_else(|| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                "HOME is not set; pass --prefix <dir>",
            )
        })?,
    };
    absolutize(&raw)
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

fn rel_to_posix_string(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Converts Unix epoch seconds to an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (pure std, zero external crates).
pub fn format_utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_timestamp(secs)
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if let Ok(meta) = fs::metadata(&candidate) {
            if meta.is_file() {
                #[cfg(unix)]
                {
                    if meta.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
                return Some(candidate);
            }
        }
    }
    None
}

fn sanitize_label(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    cleaned.trim().to_string()
}

fn extract_version_token(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    for tok in first_line.split_whitespace() {
        let trimmed = tok.trim_start_matches('v').trim_matches(|c: char| {
            c == ',' || c == ';' || c == '(' || c == ')' || c == '+' || c == '-'
        });
        if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && trimmed.contains('.') {
            return sanitize_label(trimmed);
        }
    }
    sanitize_label(first_line)
}

fn detect_toolchain() -> BTreeMap<String, String> {
    let probes = [
        ("g++", "g++"),
        ("clang++", "clang++"),
        ("clangd", "clangd"),
        ("gdb", "gdb"),
        ("clang-format", "clang-format"),
        ("cmake", "cmake"),
        ("make", "make"),
        ("ninja", "ninja"),
        ("chrome", "google-chrome"),
        ("chromium", "chromium"),
        ("chromium", "chromium-browser"),
        ("brave", "brave-browser"),
        ("edge", "microsoft-edge"),
    ];
    let mut detected = BTreeMap::new();
    for (key, bin) in probes {
        if detected.contains_key(key) {
            continue;
        }
        let Some(full_path) = find_in_path(bin) else {
            continue;
        };
        let argv = vec![full_path.to_string_lossy().into_owned(), "--version".into()];
        let opts = ProcessOptions {
            timeout: Some(Duration::from_secs(2)),
            max_output_bytes: Some(8 * 1024),
            ..Default::default()
        };
        if let Ok(out) = run_command(&argv, &opts) {
            let text = String::from_utf8_lossy(&out.stdout);
            let ver = extract_version_token(&text);
            if !ver.is_empty() {
                detected.insert(key.to_string(), ver);
            }
        }
    }
    detected
}

fn verify_bundle(bundle_path: &Path) -> Result<(InstallerTrailer, u64), InstallerError> {
    read_and_verify_trailer(bundle_path).map_err(|err| match err {
        CommonError::InvalidTrailer(m) | CommonError::IntegrityMismatch(m) => {
            InstallerError::new(EXIT_INTEGRITY_ERROR, format!("integrity check failed: {m}"))
        }
        other => InstallerError::new(
            EXIT_GENERIC_ERROR,
            format!("failed to read bundle: {other}"),
        ),
    })
}

fn stream_extract_payload(
    bundle_path: &Path,
    trailer: &InstallerTrailer,
    stub_end: u64,
    staging_dir: &Path,
) -> Result<Vec<ExtractedFile>, InstallerError> {
    let mut file = File::open(bundle_path).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("failed to reopen installer {}: {e}", bundle_path.display()),
        )
    })?;
    file.seek(SeekFrom::Start(stub_end)).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("failed to seek payload offset {stub_end}: {e}"),
        )
    })?;
    let bounded = file.take(trailer.payload_size);
    extract_tar_gz_reader(bounded, staging_dir, MAX_EXTRACT_BYTES).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("payload extraction failed: {e}"),
        )
    })
}

fn desktop_exec_escape(path_str: &str) -> String {
    let needs_quote = path_str.chars().any(|c| {
        matches!(
            c,
            ' ' | '\t'
                | '\n'
                | '"'
                | '\''
                | '\\'
                | '>'
                | '<'
                | '~'
                | '|'
                | '&'
                | ';'
                | '$'
                | '*'
                | '?'
                | '#'
                | '('
                | ')'
                | '`'
        )
    });
    if !needs_quote {
        return path_str.to_string();
    }
    let mut out = String::with_capacity(path_str.len() + 4);
    out.push('"');
    for ch in path_str.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn render_desktop_entry(prefix: &Path, version: &str) -> String {
    let template_candidates = [
        prefix.join("share/codenova/codenova.desktop.in"),
        prefix.join("share/applications/codenova.desktop.in"),
    ];
    let raw = template_candidates
        .iter()
        .find_map(|p| fs::read_to_string(p).ok())
        .unwrap_or_else(|| FALLBACK_DESKTOP_TEMPLATE.to_string());

    let exec_raw = prefix.join("bin/codenova");
    let exec_str = exec_raw.to_string_lossy();
    let exec_quoted = desktop_exec_escape(&exec_str);
    let prefix_str = prefix.to_string_lossy();
    let icon_svg = prefix.join("share/codenova/icons/codenova.svg");
    let icon_str = if icon_svg.is_file() {
        icon_svg.to_string_lossy().into_owned()
    } else {
        "codenova".to_string()
    };

    if raw.contains("@TRY_EXEC@") {
        raw.replace("@VERSION@", version)
            .replace("@EXEC@", &exec_quoted)
            .replace("@TRY_EXEC@", &exec_str)
            .replace("@PREFIX@", &prefix_str)
            .replace("@ICON@", &icon_str)
    } else {
        // packaging/codenova.desktop.in uses `TryExec=@EXEC@`; keep TryExec unquoted when needed.
        raw.replace("TryExec=@EXEC@", &format!("TryExec={exec_str}"))
            .replace("@VERSION@", version)
            .replace("@EXEC@", &exec_quoted)
            .replace("@PREFIX@", &prefix_str)
            .replace("@ICON@", &icon_str)
    }
}

fn create_or_replace_symlink(target: &Path, link_path: &Path) -> Result<(), InstallerError> {
    #[cfg(unix)]
    {
        let parent = link_path.parent().ok_or_else(|| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("symlink path has no parent: {}", link_path.display()),
            )
        })?;
        ensure_dir(parent).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("cannot create bin-link directory {}: {e}", parent.display()),
            )
        })?;

        if let Ok(meta) = fs::symlink_metadata(link_path) {
            if !meta.file_type().is_symlink() {
                return Err(InstallerError::new(
                    EXIT_IO_EXTRACT_ERROR,
                    format!(
                        "refusing to overwrite non-symlink file at {}",
                        link_path.display()
                    ),
                ));
            }
        }

        let pid = std::process::id();
        let tok = random_token_hex(6)
            .map_err(|e| InstallerError::new(EXIT_IO_EXTRACT_ERROR, e.to_string()))?;
        let tmp_link = parent.join(format!(".codenova-link-{pid}-{tok}"));
        std::os::unix::fs::symlink(target, &tmp_link).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("failed to create symlink {}: {e}", tmp_link.display()),
            )
        })?;
        if let Err(e) = fs::rename(&tmp_link, link_path) {
            let _ = fs::remove_file(&tmp_link);
            return Err(InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("failed to place symlink {}: {e}", link_path.display()),
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link_path);
        Ok(())
    }
}

fn move_file_replace(src: &Path, dst: &Path) -> Result<(), InstallerError> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(src, dst).map_err(|e| {
                InstallerError::new(
                    EXIT_IO_EXTRACT_ERROR,
                    format!("failed to install file {}: {e}", dst.display()),
                )
            })?;
            let _ = fs::remove_file(src);
            Ok(())
        }
    }
}

fn create_staging_dir(target: &Path) -> Result<TempDirGuard, InstallerError> {
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(p) = parent {
        match ensure_dir(p) {
            Ok(()) => match TempDirGuard::create_in(p) {
                Ok(g) => return Ok(g),
                Err(e) if target.is_dir() => {
                    return TempDirGuard::create_in(target).map_err(|_| e);
                }
                Err(e) => return Err(e),
            },
            Err(e) => {
                if target.is_dir() {
                    return TempDirGuard::create_in(target);
                }
                return Err(InstallerError::new(
                    EXIT_IO_EXTRACT_ERROR,
                    format!(
                        "cannot prepare target parent directory {}: {e}",
                        p.display()
                    ),
                ));
            }
        }
    }
    TempDirGuard::create_in(target)
}

fn prune_stale_files(canon_prefix: &Path, new_rel_paths: &HashSet<String>) {
    let old_manifest_path = canon_prefix.join("share/codenova/manifest.json");
    let Ok(raw) = fs::read_to_string(&old_manifest_path) else {
        return;
    };
    let Ok(old_manifest) = serde_json::from_str::<InstallManifest>(&raw) else {
        return;
    };
    if old_manifest.validate().is_err() {
        return;
    }
    for entry in old_manifest.files {
        if new_rel_paths.contains(&entry.path) {
            continue;
        }
        if let Ok(resolved) = resolve_contained_path(canon_prefix, &entry.path) {
            if resolved != canon_prefix {
                let _ = fs::remove_file(resolved);
            }
        }
    }
}

fn check_prefix_not_file(target: &Path) -> Result<(), InstallerError> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        if !meta.is_dir() {
            return Err(InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!(
                    "target path exists and is not a directory: {}",
                    target.display()
                ),
            ));
        }
    }
    Ok(())
}

fn install_extracted_into_prefix(
    staging_dir: &Path,
    prefix: &Path,
    extracted: &[ExtractedFile],
) -> Result<(PathBuf, Vec<ManifestFile>), InstallerError> {
    check_prefix_not_file(prefix)?;
    ensure_dir(prefix).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("failed to create install prefix {}: {e}", prefix.display()),
        )
    })?;
    let canon_prefix = fs::canonicalize(prefix).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("failed to resolve prefix {}: {e}", prefix.display()),
        )
    })?;

    let mut new_rel_paths = HashSet::with_capacity(extracted.len());
    let mut manifest_files = Vec::with_capacity(extracted.len());

    for item in extracted {
        let rel_str = rel_to_posix_string(&item.path);
        new_rel_paths.insert(rel_str.clone());

        let src = staging_dir.join(&item.path);
        let dst = resolve_contained_path(&canon_prefix, &rel_str).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("unsafe destination path {rel_str:?}: {e}"),
            )
        })?;
        if let Some(dst_parent) = dst.parent() {
            ensure_dir(dst_parent).map_err(|e| {
                InstallerError::new(
                    EXIT_IO_EXTRACT_ERROR,
                    format!("failed to create directory {}: {e}", dst_parent.display()),
                )
            })?;
        }
        move_file_replace(&src, &dst)?;

        let mut final_mode = item.mode & 0o777;
        if rel_str == "bin/codenova" || rel_str == "bin/codenova-uninstall" {
            final_mode = 0o755;
        }
        #[cfg(unix)]
        fs::set_permissions(&dst, fs::Permissions::from_mode(final_mode)).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!(
                    "failed to set mode {:04o} on {}: {e}",
                    final_mode,
                    dst.display()
                ),
            )
        })?;

        manifest_files.push(ManifestFile {
            path: rel_str,
            sha256: item.sha256.clone(),
            mode: format!("{final_mode:04o}"),
        });
    }

    manifest_files.sort_by(|a, b| a.path.cmp(&b.path));
    prune_stale_files(&canon_prefix, &new_rel_paths);
    Ok((canon_prefix, manifest_files))
}

fn handle_install_deps() {
    let required = [
        ("g++", "g++"),
        ("gdb", "gdb"),
        ("clangd", "clangd"),
        ("clang-format", "clang-format"),
        ("cmake", "cmake"),
        ("ninja", "ninja-build"),
    ];
    let missing_pkgs: Vec<&str> = required
        .iter()
        .filter(|(bin, _)| find_in_path(bin).is_none())
        .map(|(_, pkg)| *pkg)
        .collect();

    if missing_pkgs.is_empty() {
        println!("All recommended C++ toolchain packages appear to be installed.");
        return;
    }

    println!("Recommended missing packages: {}", missing_pkgs.join(" "));
    #[cfg(unix)]
    let is_root = unsafe { libc::geteuid() == 0 };
    #[cfg(not(unix))]
    let is_root = false;

    if is_root {
        if let Some(apt) = find_in_path("apt-get") {
            let apt_str = apt.to_string_lossy().into_owned();
            println!(
                "Running apt-get update && apt-get install -y {} ...",
                missing_pkgs.join(" ")
            );
            let _ = run_command(
                &[apt_str.clone(), "update".into()],
                &ProcessOptions {
                    timeout: Some(Duration::from_secs(120)),
                    ..Default::default()
                },
            );
            let mut argv = vec![apt_str, "install".into(), "-y".into()];
            for pkg in &missing_pkgs {
                argv.push((*pkg).to_string());
            }
            match run_command(
                &argv,
                &ProcessOptions {
                    timeout: Some(Duration::from_secs(300)),
                    ..Default::default()
                },
            ) {
                Ok(out) if out.exit_code == Some(0) => {
                    println!("Dependencies installed successfully.");
                }
                Ok(out) => {
                    eprintln!(
                        "warning: apt-get install exited with {:?}; install manually if needed.",
                        out.exit_code
                    );
                }
                Err(e) => {
                    eprintln!("warning: failed to invoke apt-get: {e}");
                }
            }
            return;
        }
    }

    println!(
        "To install them on Ubuntu/Debian, run:\n  sudo apt-get update && sudo apt-get install -y {}",
        missing_pkgs.join(" ")
    );
}

fn confirm_cli_wizard(prefix: &Path, version: &str, opts: &CliOptions) -> bool {
    println!("=== {CODENOVA_NAME} {version} Installer ===");
    println!("Install prefix:  {}", prefix.display());
    println!(
        "CLI symlink:     {}",
        if opts.no_bin_link {
            "(disabled)"
        } else {
            "~/.local/bin/codenova"
        }
    );
    println!(
        "Desktop entry:   {}",
        if opts.no_desktop {
            "(disabled)"
        } else {
            "~/.local/share/applications/codenova.desktop"
        }
    );
    print!("Proceed with installation? [y/N]: ");
    let _ = std::io::stdout().flush();

    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => false,
        Ok(_) => matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
    }
}

fn has_gui_display() -> bool {
    let disp = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    disp || wayland
}

fn run_wish_dialog(title: &str, message: &str, script: &str) -> Option<std::process::ExitStatus> {
    let wish = find_in_path("wish")?;
    let mut child = Command::new(wish)
        .env("CODENOVA_SETUP_TITLE", title)
        .env("CODENOVA_SETUP_MESSAGE", message)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    child.wait().ok()
}

fn confirm_gui_wizard(prefix: &Path, version: &str) -> Option<bool> {
    if !has_gui_display() {
        return None;
    }
    let title = format!("{CODENOVA_NAME} {version} Setup");
    let prompt = format!(
        "Install {CODENOVA_NAME} {version} to:\n{}\n\nContinue?",
        prefix.display()
    );
    if let Some(zenity) = find_in_path("zenity") {
        let argv = vec![
            zenity.to_string_lossy().into_owned(),
            "--question".into(),
            format!("--title={title}"),
            format!("--text={prompt}"),
        ];
        if let Ok(out) = run_command(&argv, &ProcessOptions::default()) {
            return Some(out.exit_code == Some(0));
        }
    }
    if let Some(kdialog) = find_in_path("kdialog") {
        let argv = vec![
            kdialog.to_string_lossy().into_owned(),
            "--title".into(),
            title.clone(),
            "--yesno".into(),
            prompt.clone(),
        ];
        if let Ok(out) = run_command(&argv, &ProcessOptions::default()) {
            return Some(out.exit_code == Some(0));
        }
    }
    let tk_script = r##"
wm title . $env(CODENOVA_SETUP_TITLE)
wm geometry . 480x230
wm resizable . 0 0
. configure -bg "#1e1e1e"
wm protocol . WM_DELETE_WINDOW { exit 10 }
frame .hdr -bg "#252526" -padx 18 -pady 14
label .hdr.t -text $env(CODENOVA_SETUP_TITLE) -bg "#252526" -fg "#4fc1ff" -font {Helvetica 14 bold} -anchor w
label .hdr.s -text "Offline C++20/23 Desktop IDE Installer" -bg "#252526" -fg "#bbbbbb" -font {Helvetica 10} -anchor w
pack .hdr.t .hdr.s -fill x
pack .hdr -fill x
frame .body -bg "#1e1e1e" -padx 18 -pady 16
label .body.m -text $env(CODENOVA_SETUP_MESSAGE) -bg "#1e1e1e" -fg "#e0e0e0" -font {Helvetica 10} -justify left -anchor w -wraplength 440
pack .body.m -fill both -expand 1
pack .body -fill both -expand 1
frame .btn -bg "#252526" -padx 18 -pady 10
button .btn.cancel -text "Cancel" -bg "#3a3d41" -fg "#ffffff" -activebackground "#505357" -activeforeground "#ffffff" -relief flat -padx 16 -pady 6 -command { exit 10 }
button .btn.ok -text "Install" -bg "#007acc" -fg "#ffffff" -activebackground "#1188dd" -activeforeground "#ffffff" -relief flat -padx 20 -pady 6 -command { exit 0 }
pack .btn.ok .btn.cancel -side right -padx 6
pack .btn -fill x -side bottom
bind . <Return> { exit 0 }
bind . <Escape> { exit 10 }
update idletasks
"##;
    if let Some(status) = run_wish_dialog(&title, &prompt, tk_script) {
        match status.code() {
            Some(0) => return Some(true),
            Some(10) => return Some(false),
            _ => {}
        }
    }
    None
}

fn notify_gui_done(prefix: &Path, version: &str) {
    if !has_gui_display() {
        return;
    }
    let title = format!("{CODENOVA_NAME} Setup");
    let text = format!(
        "{CODENOVA_NAME} {version} installed to {}",
        prefix.display()
    );
    if let Some(zenity) = find_in_path("zenity") {
        let _ = run_command(
            &[
                zenity.to_string_lossy().into_owned(),
                "--info".into(),
                format!("--title={title}"),
                format!("--text={text}"),
            ],
            &ProcessOptions::default(),
        );
        return;
    }
    if let Some(kdialog) = find_in_path("kdialog") {
        let _ = run_command(
            &[
                kdialog.to_string_lossy().into_owned(),
                "--title".into(),
                title,
                "--msgbox".into(),
                text,
            ],
            &ProcessOptions::default(),
        );
        return;
    }
    let tk_info = r##"
wm title . $env(CODENOVA_SETUP_TITLE)
wm geometry . 440x160
. configure -bg "#1e1e1e"
label .m -text $env(CODENOVA_SETUP_MESSAGE) -bg "#1e1e1e" -fg "#e0e0e0" -font {Helvetica 10} -wraplength 400 -padx 18 -pady 22
button .ok -text "OK" -bg "#007acc" -fg "#ffffff" -relief flat -padx 20 -pady 6 -command { exit 0 }
pack .m -fill both -expand 1
pack .ok -pady 12
bind . <Return> { exit 0 }
update idletasks
"##;
    let _ = run_wish_dialog(&title, &text, tk_info);
}

fn run_uninstall(opts: &CliOptions) -> Result<(), InstallerError> {
    let prefix = resolve_prefix(opts)?;
    let manifest_file = prefix.join("share/codenova/manifest.json");
    if !manifest_file.is_file() {
        return Err(InstallerError::new(
            EXIT_GENERIC_ERROR,
            format!(
                "no CodeNova installation found at {} (missing {})",
                prefix.display(),
                manifest_file.display()
            ),
        ));
    }

    let uninst_bin = prefix.join("bin/codenova-uninstall");
    if uninst_bin.is_file() {
        let mut argv = vec![
            uninst_bin.to_string_lossy().into_owned(),
            "--prefix".into(),
            prefix.to_string_lossy().into_owned(),
            "--yes".into(),
        ];
        if opts.purge_config {
            argv.push("--purge-config".into());
        }
        match run_command(
            &argv,
            &ProcessOptions {
                timeout: Some(Duration::from_secs(60)),
                ..Default::default()
            },
        ) {
            Ok(out) if out.exit_code == Some(0) => {
                print!("{}", String::from_utf8_lossy(&out.stdout));
                return Ok(());
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let code = out
                    .exit_code
                    .and_then(|c| u8::try_from(c).ok())
                    .unwrap_or(EXIT_GENERIC_ERROR);
                return Err(InstallerError::new(
                    code,
                    if stderr.trim().is_empty() {
                        format!("uninstaller exited with {:?}", out.exit_code)
                    } else {
                        stderr.trim().to_string()
                    },
                ));
            }
            Err(_) => {
                // Fall back to embedded uninstaller logic if installed binary cannot execute.
            }
        }
    }

    let report = uninstall_prefix(&prefix, opts.purge_config)
        .map_err(|e| InstallerError::new(e.exit_code, e.message))?;
    println!(
        "Uninstalled {CODENOVA_NAME} from {} ({} files, {} symlinks, {} desktop entries, {} empty dirs removed{}).",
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
    Ok(())
}

fn run_extract_only(
    bundle_path: &Path,
    extract_dir: &Path,
    trailer: &InstallerTrailer,
    stub_end: u64,
) -> Result<(), InstallerError> {
    let target = absolutize(extract_dir)?;
    check_prefix_not_file(&target)?;
    let staging = create_staging_dir(&target)?;
    let extracted = stream_extract_payload(bundle_path, trailer, stub_end, staging.path())?;

    if !target.exists() {
        ensure_dir(target.parent().unwrap_or(Path::new("."))).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!("failed to prepare destination {}: {e}", target.display()),
            )
        })?;
        // Ensure exec bits on bin/* before moving directory into place.
        for item in &extracted {
            let rel_str = rel_to_posix_string(&item.path);
            if rel_str == "bin/codenova" || rel_str == "bin/codenova-uninstall" {
                #[cfg(unix)]
                let _ = fs::set_permissions(
                    staging.path().join(&item.path),
                    fs::Permissions::from_mode(0o755),
                );
            }
        }
        fs::rename(staging.path(), &target).map_err(|e| {
            InstallerError::new(
                EXIT_IO_EXTRACT_ERROR,
                format!(
                    "failed to finalize extracted directory {}: {e}",
                    target.display()
                ),
            )
        })?;
    } else {
        let _ = install_extracted_into_prefix(staging.path(), &target, &extracted)?;
    }

    println!(
        "Extracted {} files (v{}) to {}",
        extracted.len(),
        trailer.version,
        target.display()
    );
    Ok(())
}

pub fn run_with_bundle(bundle_path: &Path, opts: &CliOptions) -> Result<(), InstallerError> {
    match opts.mode {
        Mode::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        Mode::Version => {
            println!("{CODENOVA_NAME} Setup {CODENOVA_VERSION}");
            return Ok(());
        }
        Mode::Uninstall => {
            return run_uninstall(opts);
        }
        _ => {}
    }

    // CRITICAL: Always verify embedded trailer and SHA-256 BEFORE creating ANY file or dir.
    let (trailer, stub_end) = verify_bundle(bundle_path)?;

    match opts.mode {
        Mode::Verify => {
            println!(
                "Integrity OK: {CODENOVA_NAME} v{} (payload {} bytes, sha256 {})",
                trailer.version,
                trailer.payload_size,
                trailer.sha256_hex()
            );
            return Ok(());
        }
        Mode::ExtractOnly => {
            let dst = opts.extract_dir.as_deref().ok_or_else(|| {
                InstallerError::new(EXIT_INVALID_ARGS, "--extract-only requires a directory")
            })?;
            return run_extract_only(bundle_path, dst, &trailer, stub_end);
        }
        Mode::DryRun => {
            let prefix = resolve_prefix(opts)?;
            let tc = detect_toolchain();
            println!(
                "[dry-run] Integrity OK: {CODENOVA_NAME} v{}",
                trailer.version
            );
            println!(
                "[dry-run] Payload: {} bytes (sha256 {})",
                trailer.payload_size,
                trailer.sha256_hex()
            );
            println!("[dry-run] Target prefix: {}", prefix.display());
            println!("[dry-run] Create bin symlink: {}", !opts.no_bin_link);
            println!("[dry-run] Create desktop entry: {}", !opts.no_desktop);
            println!("[dry-run] Detected toolchain entries: {}", tc.len());
            return Ok(());
        }
        _ => {}
    }

    let prefix = resolve_prefix(opts)?;
    let mut used_gui = false;

    match opts.mode {
        Mode::Silent => {}
        Mode::Cli => {
            if !confirm_cli_wizard(&prefix, &trailer.version, opts) {
                println!("Installation cancelled.");
                return Err(InstallerError::new(EXIT_CANCELLED, "cancelled by user"));
            }
        }
        Mode::Gui | Mode::Auto => {
            if let Some(accepted) = confirm_gui_wizard(&prefix, &trailer.version) {
                used_gui = true;
                if !accepted {
                    return Err(InstallerError::new(EXIT_CANCELLED, "cancelled by user"));
                }
            } else if !confirm_cli_wizard(&prefix, &trailer.version, opts) {
                println!("Installation cancelled.");
                return Err(InstallerError::new(EXIT_CANCELLED, "cancelled by user"));
            }
        }
        _ => unreachable!(),
    }

    if opts.install_deps {
        handle_install_deps();
    }

    check_prefix_not_file(&prefix)?;
    let staging = create_staging_dir(&prefix)?;
    let extracted = stream_extract_payload(bundle_path, &trailer, stub_end, staging.path())?;
    let (canon_prefix, manifest_files) =
        install_extracted_into_prefix(staging.path(), &prefix, &extracted)?;
    drop(staging);

    let mut symlinks = Vec::new();
    if !opts.no_bin_link {
        if let Some(home) = home_dir() {
            let link_path = home.join(".local/bin/codenova");
            let target_bin = canon_prefix.join("bin/codenova");
            create_or_replace_symlink(&target_bin, &link_path)?;
            symlinks.push(link_path.to_string_lossy().into_owned());
        }
    }

    let mut desktop_files = Vec::new();
    if !opts.no_desktop {
        if let Some(home) = home_dir() {
            let desktop_path = home.join(".local/share/applications/codenova.desktop");
            let content = render_desktop_entry(&canon_prefix, &trailer.version);
            atomic_write_file(&desktop_path, content.as_bytes(), Some(0o644)).map_err(|e| {
                InstallerError::new(
                    EXIT_IO_EXTRACT_ERROR,
                    format!(
                        "failed to write desktop entry {}: {e}",
                        desktop_path.display()
                    ),
                )
            })?;
            desktop_files.push(desktop_path.to_string_lossy().into_owned());
        }
    }

    let toolchain_detected = detect_toolchain();
    let manifest = InstallManifest {
        app: CODENOVA_APP_ID.to_string(),
        version: trailer.version.clone(),
        target: Some(LINUX_TARGET_TRIPLE.to_string()),
        bundled_toolchain: None,
        prefix: canon_prefix.to_string_lossy().into_owned(),
        installed_at: now_iso8601(),
        files: manifest_files,
        symlinks,
        desktop_files,
        toolchain_detected,
    };
    manifest.validate().map_err(|e| {
        InstallerError::new(
            EXIT_GENERIC_ERROR,
            format!("generated manifest failed validation: {e}"),
        )
    })?;
    let manifest_json = serde_json::to_vec_pretty(&manifest).map_err(|e| {
        InstallerError::new(
            EXIT_GENERIC_ERROR,
            format!("failed to serialize manifest: {e}"),
        )
    })?;
    let manifest_path = canon_prefix.join("share/codenova/manifest.json");
    atomic_write_file(&manifest_path, &manifest_json, Some(0o644)).map_err(|e| {
        InstallerError::new(
            EXIT_IO_EXTRACT_ERROR,
            format!("failed to write manifest {}: {e}", manifest_path.display()),
        )
    })?;

    println!(
        "Installed {CODENOVA_NAME} v{} to {} ({} files).",
        trailer.version,
        canon_prefix.display(),
        manifest.files.len()
    );
    if used_gui {
        notify_gui_done(&canon_prefix, &trailer.version);
    }

    if !opts.no_launch && opts.mode != Mode::Silent && has_gui_display() {
        let bin = canon_prefix.join("bin/codenova");
        let _ = Command::new(bin).spawn();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_validates_all_flags_and_errors() {
        let silent = parse_args([
            "--silent".into(),
            "--prefix".into(),
            "/opt/cn".into(),
            "--no-desktop".into(),
            "--no-bin-link".into(),
            "--no-launch".into(),
            "--install-deps".into(),
        ])
        .unwrap();
        assert_eq!(silent.mode, Mode::Silent);
        assert_eq!(silent.prefix, Some(PathBuf::from("/opt/cn")));
        assert!(silent.no_desktop && silent.no_bin_link && silent.no_launch && silent.install_deps);

        let ext = parse_args(["--extract-only=/tmp/out".into()]).unwrap();
        assert_eq!(ext.mode, Mode::ExtractOnly);
        assert_eq!(ext.extract_dir, Some(PathBuf::from("/tmp/out")));

        assert_eq!(parse_args(["--verify".into()]).unwrap().mode, Mode::Verify);
        assert_eq!(parse_args(["--dry-run".into()]).unwrap().mode, Mode::DryRun);
        assert_eq!(
            parse_args(["--uninstall".into(), "--purge-config".into()])
                .unwrap()
                .mode,
            Mode::Uninstall
        );
        assert_eq!(
            parse_args(["--uninstall".into(), "--silent".into()])
                .unwrap()
                .mode,
            Mode::Uninstall
        );
        assert_eq!(
            parse_args(["--silent".into(), "--uninstall".into()])
                .unwrap()
                .mode,
            Mode::Uninstall
        );
        assert_eq!(parse_args(["--cli".into()]).unwrap().mode, Mode::Cli);
        assert_eq!(parse_args(["--gui".into()]).unwrap().mode, Mode::Gui);
        assert_eq!(
            parse_args(["--version".into()]).unwrap().mode,
            Mode::Version
        );
        assert_eq!(parse_args(["--help".into()]).unwrap().mode, Mode::Help);

        for bad in [
            vec!["--unknown-flag".into()],
            vec!["--prefix".into()],
            vec!["--extract-only".into()],
            vec!["--prefix=".into()],
            vec!["unexpected-positional".into()],
        ] {
            let err = parse_args(bad).unwrap_err();
            assert_eq!(err.exit_code, EXIT_INVALID_ARGS);
        }
    }

    #[test]
    fn format_utc_timestamp_matches_known_dates() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_timestamp(1_766_620_800), "2025-12-25T00:00:00Z");
        assert_eq!(format_utc_timestamp(1_709_164_800), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn desktop_exec_escape_handles_spaces() {
        assert_eq!(
            desktop_exec_escape("/opt/codenova/bin/codenova"),
            "/opt/codenova/bin/codenova"
        );
        assert_eq!(
            desktop_exec_escape("/home/my user/codenova/bin/codenova"),
            "\"/home/my user/codenova/bin/codenova\""
        );
    }
}
