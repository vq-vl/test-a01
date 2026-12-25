use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use crate::crypto::random_token_hex;
use crate::error::{CommonError, Result};

const BINARY_SAMPLE_LEN: usize = 8192;
const TEMP_FILE_MAX_ATTEMPTS: usize = 16;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

pub(crate) fn has_windows_drive_prefix(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Strips Windows verbatim prefixes (`\\?\C:\...` -> `C:\...`, `\\?\UNC\srv\sh` -> `\\srv\sh`,
/// and forward-slash equivalents `//?/C:/...`, `//?/UNC/srv/sh`). Leaves non-verbatim paths intact.
pub fn strip_windows_verbatim(path: &str) -> Cow<'_, str> {
    if let Some(rest) = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix("//?/"))
    {
        let rb = rest.as_bytes();
        if rb.len() >= 4 && rb[..3].eq_ignore_ascii_case(b"UNC") {
            let sep = rb[3];
            if sep == b'\\' || sep == b'/' {
                let prefix = if sep == b'\\' { r"\\" } else { "//" };
                return Cow::Owned(format!("{prefix}{}", &rest[4..]));
            }
        }
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(path)
}

/// Detects Windows UNC paths (`\\server\share`, `//server/share`, including verbatim UNC forms).
pub fn is_windows_unc_path(path: &str) -> bool {
    let stripped = strip_windows_verbatim(path);
    stripped.starts_with(r"\\") || stripped.starts_with("//")
}

/// Detects Windows alternate data stream (ADS) or drive colon syntax inside a path segment.
pub fn has_alternate_data_stream(segment: &str) -> bool {
    segment.contains(':')
}

/// Returns `true` if `name` is a Windows reserved DOS device name (`CON`, `PRN`, `AUX`, `NUL`,
/// `CONIN$`, `CONOUT$`, `CLOCK$`, `COM1`–`COM9`, `LPT1`–`LPT9`, and Unicode superscripts
/// `COM¹`–`COM³`, `LPT¹`–`LPT³`), case-insensitively and ignoring trailing spaces or `.ext`.
pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "CLOCK$"
            | "COM\u{00b9}"
            | "COM\u{00b2}"
            | "COM\u{00b3}"
            | "LPT\u{00b9}"
            | "LPT\u{00b2}"
            | "LPT\u{00b3}"
    ) {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

fn is_windows_drive_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Validates that a UNC path has non-empty, non-whitespace `server` and `share` components and
/// is not a Win32 device namespace path (`\\.\...` / `//./...` or `\\?\...`).
fn is_valid_windows_unc_share(path: &str) -> bool {
    let stripped = strip_windows_verbatim(path);
    let after = if let Some(a) = stripped.strip_prefix(r"\\") {
        a
    } else if let Some(a) = stripped.strip_prefix("//") {
        a
    } else {
        return false;
    };
    if after.is_empty() || after.starts_with(['\\', '/']) {
        return false;
    }
    let mut parts = after.split(['\\', '/']);
    let Some(server) = parts.next() else {
        return false;
    };
    let Some(share) = parts.next() else {
        return false;
    };
    let server_t = server.trim();
    let share_t = share.trim();
    !server_t.is_empty()
        && !share_t.is_empty()
        && !matches!(server_t, "." | ".." | "?")
        && !matches!(share_t, "." | ".." | "?")
}

/// Cross-platform check accepting both POSIX absolute paths (`/home/...`) and Windows absolute
/// paths (`C:\...`, `C:/...`, `\\?\C:\...`, `\\?\UNC\server\share`, `\\server\share`).
/// Rejects empty/control-char/drive-relative paths, malformed verbatim/namespace paths (`\\?\/foo`,
/// `\\?\//server/share`, `\\?\\\server\share`, `\\.\...`), mixed-separator or `.`/`..` verbatim
/// UNC forms, and blank/whitespace/`.`/`..`/`?` UNC server or share components.
pub fn is_cross_platform_absolute_path(value: &str) -> bool {
    if value.is_empty() || value.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return false;
    }
    let verbatim = value
        .strip_prefix(r"\\?\")
        .map(|rest| (rest, b'\\', '/'))
        .or_else(|| value.strip_prefix("//?/").map(|rest| (rest, b'/', '\\')));
    if let Some((rest, expected_sep, forbidden_sep)) = verbatim {
        let rb = rest.as_bytes();
        if rb.len() >= 4
            && rb[..3].eq_ignore_ascii_case(b"UNC")
            && (rb[3] == b'\\' || rb[3] == b'/')
        {
            if rb[3] != expected_sep {
                return false;
            }
            let unc_rest = &rest[4..];
            if unc_rest.contains(forbidden_sep)
                || unc_rest
                    .split(expected_sep as char)
                    .any(|part| matches!(part, "." | ".."))
            {
                return false;
            }
            return is_valid_windows_unc_share(value);
        }
        return is_windows_drive_absolute(rest);
    }
    if is_windows_unc_path(value) {
        return is_valid_windows_unc_share(value);
    }
    if value.starts_with('/') {
        return true;
    }
    is_windows_drive_absolute(value)
}

/// Case-insensitive Windows path containment check after stripping `\\?\` verbatim prefixes
/// and normalizing `/` vs `\` separators at component boundaries (never raw string prefix).
#[cfg(any(windows, test))]
pub(crate) fn windows_path_starts_with(candidate: &str, root: &str) -> bool {
    let split_norm = |s: &str| -> Vec<String> {
        strip_windows_verbatim(s)
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .map(|part| part.to_lowercase())
            .collect()
    };
    let root_parts = split_norm(root);
    let cand_parts = split_norm(candidate);
    if root_parts.is_empty() || cand_parts.len() < root_parts.len() {
        return false;
    }
    let cand_is_unc = is_windows_unc_path(candidate);
    let root_is_unc = is_windows_unc_path(root);
    if cand_is_unc != root_is_unc {
        return false;
    }
    cand_parts[..root_parts.len()] == root_parts[..]
}

#[cfg(windows)]
pub(crate) fn is_contained_in_root(candidate: &Path, canon_root: &Path) -> bool {
    match (candidate.to_str(), canon_root.to_str()) {
        (Some(c), Some(r)) => windows_path_starts_with(c, r),
        _ => candidate.starts_with(canon_root),
    }
}

#[cfg(not(windows))]
pub(crate) fn is_contained_in_root(candidate: &Path, canon_root: &Path) -> bool {
    candidate.starts_with(canon_root)
}

#[cfg(windows)]
pub(crate) fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    let canon = fs::canonicalize(path)?;
    match canon.to_str() {
        Some(s) => Ok(PathBuf::from(strip_windows_verbatim(s).into_owned())),
        None => Ok(canon),
    }
}

#[cfg(not(windows))]
pub(crate) fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(path)
}

#[cfg(windows)]
pub(crate) fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Resolves `path` to an absolute path with existing prefixes canonicalized, without creating any
/// directories. Walks backward to the deepest existing ancestor, calls `canonicalize_clean`, and
/// replays trailing components (`CurDir`, `ParentDir`, `Normal`), re-canonicalizing whenever an
/// intermediate path exists. Returns `Ok(None)` if no ancestor can be resolved or a root/prefix
/// component appears inside the suffix.
pub(crate) fn resolve_noncreating_path(path: &Path) -> Result<Option<PathBuf>> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| CommonError::io("reading current working directory", e))?
            .join(path)
    };
    let mut probe = abs.as_path();
    let mut suffix: Vec<Component<'_>> = Vec::new();
    loop {
        if let Ok(canon) = canonicalize_clean(probe) {
            let mut full = canon;
            for comp in suffix.into_iter().rev() {
                match comp {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        full.pop();
                        if let Ok(resolved) = canonicalize_clean(&full) {
                            full = resolved;
                        }
                    }
                    Component::Normal(seg) => {
                        full.push(seg);
                        if let Ok(resolved) = canonicalize_clean(&full) {
                            full = resolved;
                        }
                    }
                    Component::RootDir | Component::Prefix(_) => return Ok(None),
                }
            }
            return Ok(Some(full));
        }
        let mut comps = probe.components();
        let Some(last) = comps.next_back() else {
            return Ok(None);
        };
        match last {
            Component::Normal(_) | Component::CurDir | Component::ParentDir => {
                suffix.push(last);
                let parent = comps.as_path();
                if parent.as_os_str().is_empty() {
                    return Ok(None);
                }
                probe = parent;
            }
            Component::RootDir | Component::Prefix(_) => return Ok(None),
        }
    }
}

/// Pure lexical validation of a relative path across both POSIX and Windows rules.
///
/// Rejects empty strings, NUL bytes, ASCII control characters, backslashes, UNC prefixes, Windows
/// drive prefixes, leading `/`, `..` components, ADS (`:`), and Windows reserved device names
/// (`CON`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, superscript `COM¹`–`COM³`/`LPT¹`–`LPT³`, etc.).
/// Collapses `.` and duplicate slashes; `"."` / `"./"` returns `PathBuf::from(".")`.
pub fn validate_relative_path(rel: &str) -> Result<PathBuf> {
    if rel.is_empty() {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "empty path",
        });
    }
    if rel.bytes().any(|b| b == 0) {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "path contains NUL byte",
        });
    }
    if rel.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "path contains ASCII control character",
        });
    }
    if is_windows_unc_path(rel) {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "UNC or double-slash path is not allowed",
        });
    }
    if rel.contains('\\') {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "backslash is not allowed in relative path",
        });
    }
    if has_windows_drive_prefix(rel.as_bytes()) {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "drive prefix is not allowed in relative path",
        });
    }
    if rel.starts_with('/') {
        return Err(CommonError::InvalidPath {
            path: rel.to_string(),
            reason: "absolute path is not allowed",
        });
    }

    let mut normalized = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                if let Some(s) = seg.to_str() {
                    if has_alternate_data_stream(s) {
                        return Err(CommonError::InvalidPath {
                            path: rel.to_string(),
                            reason: "colon / alternate data stream is not allowed",
                        });
                    }
                    if s.ends_with(' ') || s.ends_with('.') {
                        return Err(CommonError::InvalidPath {
                            path: rel.to_string(),
                            reason: "path component must not end with trailing space or '.'",
                        });
                    }
                    if is_windows_reserved_name(s) {
                        return Err(CommonError::InvalidPath {
                            path: rel.to_string(),
                            reason: "Windows reserved device name is not allowed",
                        });
                    }
                }
                normalized.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(CommonError::InvalidPath {
                    path: rel.to_string(),
                    reason: "parent directory traversal '..' is not allowed",
                });
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(CommonError::InvalidPath {
                    path: rel.to_string(),
                    reason: "absolute or prefixed path is not allowed",
                });
            }
        }
    }

    if normalized.as_os_str().is_empty() {
        Ok(PathBuf::from("."))
    } else {
        Ok(normalized)
    }
}

/// Resolves `rel` strictly inside `root`, defending against traversal, prefix collisions,
/// Windows `\\?\` / UNC / ADS / reserved-name escapes, escaping symlinks/reparse points,
/// chained symlinks, symlink loops, and dangling symlinks.
///
/// Note on TOCTOU: like any userland path validator, a concurrent local attacker with write
/// permissions inside `root` could swap a directory for a symlink/junction between this check
/// and a subsequent `open()`. Critical writers add `O_CREAT | O_EXCL | O_NOFOLLOW` on Unix.
pub fn resolve_contained_path(root: &Path, rel: &str) -> Result<PathBuf> {
    if root.as_os_str().is_empty() {
        return Err(CommonError::InvalidPath {
            path: String::new(),
            reason: "empty root path",
        });
    }
    let normalized = validate_relative_path(rel)?;

    let canon_root = canonicalize_clean(root)
        .map_err(|e| CommonError::io(format!("canonicalizing root {root:?}"), e))?;
    if !canon_root.is_dir() {
        return Err(CommonError::InvalidPath {
            path: root.to_string_lossy().into_owned(),
            reason: "root is not a directory",
        });
    }

    if normalized == Path::new(".") {
        return Ok(canon_root);
    }

    // Inspect raw `rel` because `Path::components()` normalizes away non-leading `CurDir`
    // (e.g. `"file.cpp/."` yields only `[Normal("file.cpp")]`).
    let trailing_cur_dir = rel.trim_end_matches('/').rsplit('/').next() == Some(".");
    let mut cur = canon_root.clone();
    let mut seen_missing = false;

    let mut comps = normalized.components().peekable();
    while let Some(comp) = comps.next() {
        let Component::Normal(seg) = comp else {
            return Err(CommonError::InvalidPath {
                path: rel.to_string(),
                reason: "unexpected non-normal path component",
            });
        };
        let has_more = comps.peek().is_some();
        cur.push(seg);

        if seen_missing {
            continue;
        }

        match fs::symlink_metadata(&cur) {
            Ok(meta) if is_link_or_reparse(&meta) => match canonicalize_clean(&cur) {
                Ok(target) => {
                    if !is_contained_in_root(&target, &canon_root) {
                        return Err(CommonError::PathEscape {
                            path: rel.to_string(),
                        });
                    }
                    if (has_more || trailing_cur_dir) && !target.is_dir() {
                        return Err(CommonError::io(
                            format!("inspecting path {cur:?}"),
                            std::io::Error::new(
                                ErrorKind::NotADirectory,
                                "path component is not a directory",
                            ),
                        ));
                    }
                    cur = target;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    // Reject dangling symlinks/junctions rather than treating them as missing.
                    return Err(CommonError::PathEscape {
                        path: rel.to_string(),
                    });
                }
                Err(e) => {
                    return Err(CommonError::io(format!("resolving symlink {cur:?}"), e));
                }
            },
            Ok(meta) => {
                // Verify intermediate components (and leaves followed by '/.') are directories here
                // so Windows (which returns ERROR_PATH_NOT_FOUND rather than ENOTDIR) matches POSIX.
                if (has_more || trailing_cur_dir) && !meta.is_dir() {
                    return Err(CommonError::io(
                        format!("inspecting path {cur:?}"),
                        std::io::Error::new(
                            ErrorKind::NotADirectory,
                            "path component is not a directory",
                        ),
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                seen_missing = true;
            }
            Err(e) => {
                return Err(CommonError::io(format!("inspecting path {cur:?}"), e));
            }
        }
    }

    if !is_contained_in_root(&cur, &canon_root) {
        return Err(CommonError::PathEscape {
            path: rel.to_string(),
        });
    }
    Ok(cur)
}

/// Ensures `path` exists as a directory (rejecting empty paths or existing non-directories).
pub fn ensure_dir(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err(CommonError::InvalidPath {
            path: String::new(),
            reason: "empty directory path",
        });
    }
    fs::create_dir_all(path).map_err(|e| CommonError::io(format!("creating directory {path:?}"), e))
}

pub(crate) struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn defuse(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) fn parent_dir_or_dot(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

pub(crate) fn create_temp_sibling(
    parent: &Path,
    create_mode: u32,
) -> Result<(File, TempFileGuard)> {
    let pid = std::process::id();
    for _ in 0..TEMP_FILE_MAX_ATTEMPTS {
        let rand16 = random_token_hex(8)?;
        let candidate = parent.join(format!(".codenova-tmp-{pid}-{rand16}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            opts.mode(create_mode).custom_flags(libc::O_NOFOLLOW);
        }
        #[cfg(not(unix))]
        let _ = create_mode;

        match opts.open(&candidate) {
            Ok(file) => {
                return Ok((
                    file,
                    TempFileGuard {
                        path: candidate,
                        armed: true,
                    },
                ));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(CommonError::io(
                    format!("creating temporary file in {parent:?}"),
                    e,
                ));
            }
        }
    }
    Err(CommonError::io(
        format!("creating temporary file in {parent:?}"),
        std::io::Error::new(
            ErrorKind::AlreadyExists,
            "exhausted unique temporary filename attempts",
        ),
    ))
}

pub(crate) fn replace_file_atomic(src: &Path, dst: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        let to_wide = |p: &Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let src_w = to_wide(src);
        let dst_w = to_wide(dst);
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            return Err(CommonError::io(
                format!("replacing {dst:?}"),
                std::io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
            .map_err(|e| CommonError::io(format!("renaming temporary file to {dst:?}"), e))
    }
}

pub(crate) fn sync_parent_dir_best_effort(parent: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = parent;
}

/// Atomically writes `bytes` to `path` via an exclusive sibling temp file, `sync_all`,
/// optional Unix permission change (`fchmod` stripping `0o7000`), and atomic replace/rename.
pub fn atomic_write_file(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    if path.as_os_str().is_empty() || path.file_name().is_none() {
        return Err(CommonError::InvalidPath {
            path: path.to_string_lossy().into_owned(),
            reason: "target path must specify a filename",
        });
    }

    let parent = parent_dir_or_dot(path);
    ensure_dir(parent)?;

    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_dir() {
            return Err(CommonError::InvalidPath {
                path: path.to_string_lossy().into_owned(),
                reason: "target path is a directory",
            });
        }
    }

    // Use 0o600 immediately when an explicit mode is requested so secret files (e.g.
    // --ready-file containing auth tokens) are never briefly world-readable on Unix.
    let create_mode = if mode.is_some() { 0o600 } else { 0o666 };
    let (mut file, mut guard) = create_temp_sibling(parent, create_mode)?;

    file.write_all(bytes)
        .map_err(|e| CommonError::io(format!("writing temporary file for {path:?}"), e))?;
    file.sync_all()
        .map_err(|e| CommonError::io(format!("syncing temporary file for {path:?}"), e))?;

    #[cfg(unix)]
    if let Some(m) = mode {
        file.set_permissions(fs::Permissions::from_mode(m & 0o777))
            .map_err(|e| CommonError::io(format!("setting permissions on {path:?}"), e))?;
    }
    #[cfg(not(unix))]
    let _ = mode;

    drop(file);

    replace_file_atomic(guard.path(), path)?;
    guard.defuse();
    sync_parent_dir_best_effort(parent);
    Ok(())
}

/// Heuristic binary detector inspecting up to 8192 bytes.
///
/// Treats NUL bytes, >10% suspicious ASCII control bytes, and invalid UTF-8 (except a
/// multi-byte codepoint split strictly at the 8192-byte window boundary) as binary.
/// Valid Vietnamese/CJK/emoji UTF-8 text returns `false`.
pub fn is_probably_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let sample = &bytes[..bytes.len().min(BINARY_SAMPLE_LEN)];
    let mut suspicious_ctrl = 0usize;
    for &b in sample {
        if b == 0 {
            return true;
        }
        if matches!(b, 0x01..=0x08 | 0x0B | 0x0E..=0x1F | 0x7F) {
            suspicious_ctrl += 1;
        }
    }
    if suspicious_ctrl * 10 > sample.len() {
        return true;
    }
    match std::str::from_utf8(sample) {
        Ok(_) => false,
        Err(e) => !(bytes.len() > BINARY_SAMPLE_LEN && e.error_len().is_none()),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn windows_path_helpers_work_portably() {
        assert_eq!(
            strip_windows_verbatim(r"\\?\C:\ws\main.cpp"),
            r"C:\ws\main.cpp"
        );
        assert_eq!(
            strip_windows_verbatim("//?/C:/ws/main.cpp"),
            "C:/ws/main.cpp"
        );
        assert_eq!(
            strip_windows_verbatim(r"\\?\UNC\server\share\dir"),
            r"\\server\share\dir"
        );
        assert_eq!(
            strip_windows_verbatim("//?/unc/server/share/dir"),
            "//server/share/dir"
        );
        assert_eq!(strip_windows_verbatim(r"\\.\pipe\foo"), r"\\.\pipe\foo");
        assert_eq!(strip_windows_verbatim("/home/user/ws"), "/home/user/ws");

        assert!(is_windows_unc_path(r"\\server\share\a"));
        assert!(is_windows_unc_path("//server/share/a"));
        assert!(is_windows_unc_path(r"\\?\UNC\server\share\a"));
        assert!(!is_windows_unc_path("/etc/passwd"));
        assert!(!is_windows_unc_path("src/main.cpp"));

        assert!(has_alternate_data_stream("main.cpp:Zone.Identifier"));
        assert!(has_alternate_data_stream("foo:$DATA"));
        assert!(!has_alternate_data_stream("main.cpp"));

        for reserved in [
            "CON",
            "con",
            "PRN.txt",
            "aux .cpp",
            "NUL",
            "CONIN$",
            "conout$.txt",
            "CLOCK$",
            "clock$ ",
            "COM1",
            "com9.h",
            "LPT1",
            "lpt9.",
            "COM\u{00b9}",
            "com\u{00b2}.txt",
            "COM\u{00b3} ",
            "LPT\u{00b9}",
            "lpt\u{00b2}.",
            "LPT\u{00b3}",
        ] {
            assert!(
                is_windows_reserved_name(reserved),
                "expected reserved name: {reserved}"
            );
        }
        for allowed in [
            "console.cpp",
            "COM0",
            "COM10",
            "LPT0",
            "COM\u{2074}",
            "null_ptr.h",
            "main.cpp",
        ] {
            assert!(
                !is_windows_reserved_name(allowed),
                "expected allowed name: {allowed}"
            );
        }

        assert!(is_cross_platform_absolute_path("/home/dev/codenova"));
        assert!(is_cross_platform_absolute_path(r"C:\Users\dev\CodeNova"));
        assert!(is_cross_platform_absolute_path("C:/Users/dev/CodeNova"));
        assert!(is_cross_platform_absolute_path(
            r"\\?\C:\Users\dev\CodeNova"
        ));
        assert!(is_cross_platform_absolute_path(r"\\?\C:\foo"));
        assert!(is_cross_platform_absolute_path(r"\\?\C:/foo"));
        assert!(is_cross_platform_absolute_path("//?/C:/foo"));
        assert!(is_cross_platform_absolute_path(r"\\server\share\codenova"));
        assert!(is_cross_platform_absolute_path(r"\\server\share"));
        assert!(is_cross_platform_absolute_path("//server/share"));
        assert!(is_cross_platform_absolute_path(
            r"\\?\UNC\server\share\codenova"
        ));
        assert!(is_cross_platform_absolute_path(r"\\?\UNC\server\share"));
        assert!(is_cross_platform_absolute_path(r"\\?\UNC\server\share\dir"));
        assert!(is_cross_platform_absolute_path("//?/UNC/server/share"));
        assert!(!is_cross_platform_absolute_path("relative/path"));
        assert!(!is_cross_platform_absolute_path("C:relative.cpp"));
        assert!(!is_cross_platform_absolute_path(""));
        assert!(!is_cross_platform_absolute_path("/bad\0path"));
        assert!(!is_cross_platform_absolute_path("//"));
        assert!(!is_cross_platform_absolute_path(r"\\"));
        assert!(!is_cross_platform_absolute_path(r"\\server"));
        assert!(!is_cross_platform_absolute_path(r"\\server\"));
        assert!(!is_cross_platform_absolute_path(r"\\.\pipe\foo"));
        assert!(!is_cross_platform_absolute_path("//./pipe/foo"));
        assert!(!is_cross_platform_absolute_path(r"\\?\UNC\.\pipe\foo"));
        assert!(!is_cross_platform_absolute_path(r"\\?\UNC\?\C:\foo"));
        for malformed in [
            r"\\?\/foo",
            "//?//etc/passwd",
            r"\\?\/",
            r"\\?\//server/share",
            r"\\?\\\server\share",
            r"\\?\UNC\server\ ",
            r"\\?\UNC\ \share",
            r"\\server\ ",
            r"\\ \share",
            r"\\?\UNC\server\",
            r"\\?\UNC\\share",
            r"\\?\\?\C:\foo",
            r"\\?\C:",
            r"\\?\C:foo",
            // RES-1: trimmed '.' / '..' / '?' UNC server and share components.
            r"\\?\UNC\ . \share",
            r"\\?\UNC\ ? \share",
            r"\\ . \share",
            r"\\?\UNC\..\share",
            r"\\?\UNC\server\.",
            r"\\?\UNC\server\..",
            r"\\?\UNC\server\?",
            r"\\server\.",
            r"\\server\..",
            // RES-2: ASCII control characters across POSIX, drive, and UNC forms.
            "/opt/codenova\n",
            "/opt/codenova\x1b[31m",
            "/opt/codenova\x7f",
            "C:\\foo\r\n",
            "C:\\foo\t",
            "\\\\?\\C:\\foo\x01",
            "\\\\?\\UNC\\server\\\x01",
            "\\\\?\\UNC\\server\\\t",
            "\\\\?\\UNC\\server\\share\n",
            "\\\\?\\UNC\\server\\share\x7f",
            // RES-3: mixed verbatim UNC separators and '.'/'..' components.
            r"\\?\unc/server/share",
            r"\\?\UNC/server/share",
            r"\\?\UNC\server/share",
            "//?/UNC\\server\\share",
            "//?/UNC/server\\share",
            r"\\?\UNC\server\share\..\escape",
            "//?/UNC/server/share/../escape",
            r"\\?\UNC\server\share\.\child",
        ] {
            assert!(
                !is_cross_platform_absolute_path(malformed),
                "expected malformed absolute path to be rejected: {malformed:?}"
            );
        }
        // is_windows_unc_path stays strict/fail-closed for relative-path validation.
        assert!(is_windows_unc_path(r"\\.\pipe\foo"));
        assert!(is_windows_unc_path("//"));

        assert!(windows_path_starts_with(
            r"\\?\c:\WS\src\main.cpp",
            r"C:\ws"
        ));
        assert!(windows_path_starts_with("C:/ws/src/main.cpp", r"\\?\C:\ws"));
        assert!(windows_path_starts_with(r"C:\Đường\main.cpp", r"c:\đường"));
        assert!(!windows_path_starts_with(r"C:\ws2\secret.cpp", r"C:\ws"));
        assert!(!windows_path_starts_with(r"D:\ws\main.cpp", r"C:\ws"));
        assert!(!windows_path_starts_with(r"\\server\share\ws\a", r"C:\ws"));
    }

    #[test]
    fn windows_verbatim_multibyte_utf8_does_not_panic() {
        let dir = TempDir::new().unwrap();
        let samples = [
            (r"\\?\aệ", "aệ"),
            ("//?/aệ", "aệ"),
            (r"\\?\éé", "éé"),
            ("//?/abé", "abé"),
            ("//?/😀", "😀"),
            (r"\\?\a😀", "a😀"),
        ];
        for (input, expected_stripped) in samples {
            assert_eq!(strip_windows_verbatim(input), expected_stripped);
            assert!(!is_windows_unc_path(input));
            assert!(!is_cross_platform_absolute_path(input));
            // Must not panic and must reject verbatim/backslash/leading-slash inputs.
            let res = resolve_contained_path(dir.path(), input);
            assert!(
                matches!(res, Err(CommonError::InvalidPath { .. })),
                "expected InvalidPath for {input:?}, got {res:?}"
            );
        }
    }

    #[test]
    fn resolve_valid_contained_paths() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("ws");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/b.cpp"), "int main(){}").unwrap();
        let canon_root = canonicalize_clean(&root).unwrap();

        assert_eq!(resolve_contained_path(&root, ".").unwrap(), canon_root);
        assert_eq!(resolve_contained_path(&root, "./").unwrap(), canon_root);
        assert_eq!(
            resolve_contained_path(&root, "./a/b.cpp").unwrap(),
            canon_root.join("a/b.cpp")
        );
        assert_eq!(
            resolve_contained_path(&root, "a//b.cpp").unwrap(),
            canon_root.join("a/b.cpp")
        );
        assert_eq!(
            resolve_contained_path(&root, "new1/new2/main.cpp").unwrap(),
            canon_root.join("new1/new2/main.cpp")
        );
        assert_eq!(
            resolve_contained_path(&root, "Xin chào/chương_trình.cpp").unwrap(),
            canon_root.join("Xin chào/chương_trình.cpp")
        );
        assert_eq!(
            resolve_contained_path(&root, "a$(touch x);y.cpp").unwrap(),
            canon_root.join("a$(touch x);y.cpp")
        );
    }

    #[test]
    fn resolve_rejects_traversal_abs_nul_and_windows_paths() {
        let dir = TempDir::new().unwrap();
        let bad = [
            "",
            "..",
            "../x",
            "a/../../x",
            "a/../b",
            "/etc/passwd",
            "/",
            "//etc",
            "a\0b",
            "a\\b",
            "..\\etc\\passwd",
            r"\\server\share\x",
            r"\\?\C:\Windows\System32",
            "C:evil.txt",
            "c:/foo",
            "C:\\x",
            "main.cpp:Zone.Identifier",
            "src/CON",
            "src/nul.txt",
            "COM1.cpp",
            "lpt9",
            "CONIN$",
            "CONOUT$",
            "CLOCK$",
            ".. ",
            "foo.",
            "foo ",
            "a/foo./b",
            "build/app\n",
            "build/app\r",
            "build/app\t",
            "bin/app\x1b[31m",
            "bin/app\x7f",
            "bin/app\x01",
            "COM\u{00b9}",
            "lpt\u{00b3}.cpp",
        ];
        for rel in bad {
            let res = resolve_contained_path(dir.path(), rel);
            assert!(
                matches!(res, Err(CommonError::InvalidPath { .. })),
                "expected InvalidPath for {rel:?}, got {res:?}"
            );
        }
    }

    #[test]
    fn resolve_regular_file_as_parent_and_bad_roots_error() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("f.cpp");
        fs::write(&file, "int x;").unwrap();
        let subdir = dir.path().join("subdir");
        fs::create_dir(&subdir).unwrap();
        let res = resolve_contained_path(dir.path(), "f.cpp/child.cpp");
        assert!(matches!(res, Err(CommonError::Io { .. })));

        // LOW-1: trailing '/.' on a regular file must fail with NotADirectory, while '.'/'./'/'subdir/.' succeed.
        let dot_on_file = resolve_contained_path(dir.path(), "f.cpp/.");
        assert!(
            matches!(
                &dot_on_file,
                Err(CommonError::Io { source, .. }) if source.kind() == ErrorKind::NotADirectory
            ),
            "expected NotADirectory for f.cpp/., got {dot_on_file:?}"
        );
        let dot_slash_on_file = resolve_contained_path(dir.path(), "f.cpp/./");
        assert!(
            matches!(
                &dot_slash_on_file,
                Err(CommonError::Io { source, .. }) if source.kind() == ErrorKind::NotADirectory
            ),
            "expected NotADirectory for f.cpp/./, got {dot_slash_on_file:?}"
        );
        assert_eq!(
            resolve_contained_path(dir.path(), "subdir/.").unwrap(),
            canonicalize_clean(&subdir).unwrap()
        );
        assert_eq!(
            resolve_contained_path(dir.path(), ".").unwrap(),
            canonicalize_clean(dir.path()).unwrap()
        );
        assert_eq!(
            resolve_contained_path(dir.path(), "./").unwrap(),
            canonicalize_clean(dir.path()).unwrap()
        );

        assert!(matches!(
            resolve_contained_path(Path::new(""), "a.cpp"),
            Err(CommonError::InvalidPath { .. })
        ));
        assert!(matches!(
            resolve_contained_path(&file, "a.cpp"),
            Err(CommonError::InvalidPath { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_symlink_cases_and_prefix_collision() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let root2 = dir.path().join("root2");
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(&root2).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root2.join("secret"), "nope").unwrap();
        fs::write(outside.join("passwd"), "nope").unwrap();

        let root_link = dir.path().join("root_link");
        symlink(&root, &root_link).unwrap();
        let canon_root = fs::canonicalize(&root).unwrap();

        assert_eq!(
            resolve_contained_path(&root_link, "src/main.cpp").unwrap(),
            canon_root.join("src/main.cpp")
        );

        symlink(root.join("src"), root.join("alias")).unwrap();
        assert_eq!(
            resolve_contained_path(&root, "alias/new.cpp").unwrap(),
            canon_root.join("src/new.cpp")
        );

        symlink(root2.join("secret"), root.join("sneak")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "sneak"),
            Err(CommonError::PathEscape { .. })
        ));

        symlink(&outside, root.join("esc_dir")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "esc_dir/passwd"),
            Err(CommonError::PathEscape { .. })
        ));
        assert!(matches!(
            resolve_contained_path(&root, "esc_dir/b/c/new.cpp"),
            Err(CommonError::PathEscape { .. })
        ));

        symlink(outside.join("passwd"), root.join("esc_leaf")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "esc_leaf"),
            Err(CommonError::PathEscape { .. })
        ));

        symlink(root.join("esc_leaf"), root.join("chain")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "chain"),
            Err(CommonError::PathEscape { .. })
        ));

        symlink(outside.join("does_not_exist"), root.join("dangling_leaf")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "dangling_leaf"),
            Err(CommonError::PathEscape { .. })
        ));
        symlink(outside.join("missing_dir"), root.join("dangling_dir")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "dangling_dir/a/b.cpp"),
            Err(CommonError::PathEscape { .. })
        ));

        symlink(root.join("loop_b"), root.join("loop_a")).unwrap();
        symlink(root.join("loop_a"), root.join("loop_b")).unwrap();
        assert!(matches!(
            resolve_contained_path(&root, "loop_a"),
            Err(CommonError::Io { .. })
        ));
    }

    #[test]
    fn atomic_write_creates_overwrites_modes_and_cleans_temp() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("nested/sub/secret.json");

        atomic_write_file(&target, b"first", Some(0o600)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o600
        );

        atomic_write_file(&target, b"second-content", Some(0o4755)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second-content");
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o755
        );

        for entry in fs::read_dir(target.parent().unwrap()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(".codenova-tmp-"),
                "temp file leaked: {name}"
            );
        }

        let long_name = "a".repeat(240);
        let long_path = dir.path().join(&long_name);
        atomic_write_file(&long_path, b"long-ok", None).unwrap();
        assert_eq!(fs::read(&long_path).unwrap(), b"long-ok");

        assert!(matches!(
            atomic_write_file(dir.path(), b"x", None),
            Err(CommonError::InvalidPath { .. })
        ));
        assert!(matches!(
            atomic_write_file(Path::new(""), b"x", None),
            Err(CommonError::InvalidPath { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_replaces_symlink_without_modifying_target() {
        let dir = TempDir::new().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"original").unwrap();
        let link = dir.path().join("link.txt");
        symlink(&outside, &link).unwrap();

        atomic_write_file(&link, b"replaced", Some(0o644)).unwrap();
        assert!(!fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&link).unwrap(), b"replaced");
        assert_eq!(fs::read(&outside).unwrap(), b"original");
    }

    #[test]
    fn is_probably_binary_cases() {
        assert!(!is_probably_binary(b""));
        assert!(!is_probably_binary(
            b"#include <iostream>\nint main() { return 0; }\n"
        ));
        assert!(!is_probably_binary(
            "Xin chào Việt Nam — lập trình C++20!\n".as_bytes()
        ));

        let mut long_vn = vec![b'a'; 8191];
        long_vn.extend_from_slice("ệ".as_bytes());
        long_vn.extend_from_slice(b" ok\n");
        assert!(!is_probably_binary(&long_vn));

        assert!(is_probably_binary(b"abc\0def"));
        assert!(is_probably_binary(b"\x7fELF\x02\x01\x01\x00"));

        let mut ctrl = vec![b'a'; 80];
        ctrl.extend(vec![0x07u8; 20]);
        assert!(is_probably_binary(&ctrl));

        assert!(is_probably_binary(&[0xFF, 0xFE, 0xFD, 0xFC]));
    }

    #[test]
    fn ensure_dir_cases() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("x/y/z");
        ensure_dir(&nested).unwrap();
        assert!(nested.is_dir());
        ensure_dir(&nested).unwrap();

        assert!(matches!(
            ensure_dir(Path::new("")),
            Err(CommonError::InvalidPath { .. })
        ));

        let file = dir.path().join("regular");
        fs::write(&file, b"hi").unwrap();
        assert!(matches!(ensure_dir(&file), Err(CommonError::Io { .. })));
    }
}
