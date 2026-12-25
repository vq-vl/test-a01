use std::cell::Cell;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, EntryType, Header};

use crate::crypto::{hex_encode, STREAM_BUFFER_SIZE};
use crate::error::{CommonError, Result};
use crate::fs_safe::{
    canonicalize_clean, create_temp_sibling, ensure_dir, has_alternate_data_stream,
    has_windows_drive_prefix, is_contained_in_root, is_link_or_reparse, is_windows_reserved_name,
    is_windows_unc_path, parent_dir_or_dot, replace_file_atomic, resolve_noncreating_path,
    sync_parent_dir_best_effort, validate_relative_path,
};

pub const MAX_ARCHIVE_ENTRIES: usize = 50_000;
pub const MAX_TRAILING_GZIP_BYTES: u64 = 1024 * 1024;
const METADATA_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFile {
    pub path: PathBuf,
    pub size: u64,
    pub mode: u32,
    pub sha256: String,
}

struct LimitedReader<R> {
    inner: R,
    read_so_far: u64,
    limit: u64,
    hit_limit: Rc<Cell<bool>>,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self.limit.saturating_sub(self.read_so_far);
        if remaining == 0 {
            let mut probe = [0u8; 1];
            match self.inner.read(&mut probe) {
                Ok(0) => return Ok(0),
                Ok(_) => {
                    self.hit_limit.set(true);
                    return Err(std::io::Error::other(
                        "decompressed archive stream exceeded safety limit",
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        let max_len = buf
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..max_len])?;
        self.read_so_far = self.read_so_far.saturating_add(n as u64);
        Ok(n)
    }
}

struct CollectedEntry {
    rel_str: String,
    abs_path: PathBuf,
    is_dir: bool,
    mode: u32,
    size: u64,
}

fn collect_entries_recursive(root: &Path, cur: &Path, out: &mut Vec<CollectedEntry>) -> Result<()> {
    let rd =
        fs::read_dir(cur).map_err(|e| CommonError::io(format!("reading directory {cur:?}"), e))?;
    for item in rd {
        let item = item.map_err(|e| CommonError::io(format!("iterating directory {cur:?}"), e))?;
        let abs = item.path();
        let meta =
            fs::symlink_metadata(&abs).map_err(|e| CommonError::io(format!("stat {abs:?}"), e))?;
        let ft = meta.file_type();

        let rel_os = abs
            .strip_prefix(root)
            .map_err(|_| CommonError::PathEscape {
                path: abs.to_string_lossy().into_owned(),
            })?;
        #[cfg(windows)]
        let rel_candidate = {
            let mut parts = Vec::new();
            for comp in rel_os.components() {
                let Component::Normal(seg) = comp else {
                    return Err(CommonError::InvalidPath {
                        path: rel_os.to_string_lossy().into_owned(),
                        reason: "non-normal component in archive source path",
                    });
                };
                let seg_str = seg.to_str().ok_or_else(|| CommonError::InvalidPath {
                    path: rel_os.to_string_lossy().into_owned(),
                    reason: "non-UTF-8 path in archive source",
                })?;
                if seg_str.contains(['\\', '/']) {
                    return Err(CommonError::InvalidPath {
                        path: rel_os.to_string_lossy().into_owned(),
                        reason: "path separator inside archive source component",
                    });
                }
                parts.push(seg_str);
            }
            parts.join("/")
        };
        #[cfg(not(windows))]
        let rel_candidate = rel_os
            .to_str()
            .ok_or_else(|| CommonError::InvalidPath {
                path: rel_os.to_string_lossy().into_owned(),
                reason: "non-UTF-8 path in archive source",
            })?
            .to_string();
        let normalized = validate_relative_path(&rel_candidate)?;
        let norm_str = normalized
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        if is_link_or_reparse(&meta) {
            return Err(CommonError::UnsafeArchiveEntry {
                path: norm_str,
                reason: "symlinks and reparse points are not permitted in source directory".into(),
            });
        }
        if !ft.is_file() && !ft.is_dir() {
            return Err(CommonError::UnsafeArchiveEntry {
                path: norm_str,
                reason: "special file (FIFO/socket/device) is not permitted".into(),
            });
        }

        #[cfg(unix)]
        let raw_mode = meta.permissions().mode();
        #[cfg(not(unix))]
        let raw_mode = if ft.is_dir() { 0o755 } else { 0o644 };

        if ft.is_dir() {
            out.push(CollectedEntry {
                rel_str: norm_str,
                abs_path: abs.clone(),
                is_dir: true,
                mode: (raw_mode & 0o777) | 0o700,
                size: 0,
            });
            collect_entries_recursive(root, &abs, out)?;
        } else {
            out.push(CollectedEntry {
                rel_str: norm_str,
                abs_path: abs,
                is_dir: false,
                mode: raw_mode & 0o777,
                size: meta.len(),
            });
        }
    }
    Ok(())
}

/// Deterministically creates a `.tar.gz` archive of `src_dir` at `out_path`, returning the
/// compressed byte length. Rejects symlinks, reparse points, special files, and self-inclusion.
pub fn create_tar_gz(src_dir: &Path, out_path: &Path) -> Result<u64> {
    if out_path.as_os_str().is_empty() || out_path.file_name().is_none() {
        return Err(CommonError::InvalidPath {
            path: out_path.to_string_lossy().into_owned(),
            reason: "archive output path must specify a filename",
        });
    }

    let canon_src = canonicalize_clean(src_dir)
        .map_err(|e| CommonError::io(format!("canonicalizing source dir {src_dir:?}"), e))?;
    if !canon_src.is_dir() {
        return Err(CommonError::InvalidPath {
            path: src_dir.to_string_lossy().into_owned(),
            reason: "source path is not a directory",
        });
    }

    if let Some(resolved_out) = resolve_noncreating_path(out_path)? {
        if is_contained_in_root(&resolved_out, &canon_src) {
            return Err(CommonError::InvalidArgument(
                "archive output path must not be inside source directory".into(),
            ));
        }
    }

    let mut entries = Vec::new();
    collect_entries_recursive(&canon_src, &canon_src, &mut entries)?;
    entries.sort_by(|a, b| a.rel_str.cmp(&b.rel_str));

    let parent = parent_dir_or_dot(out_path);
    ensure_dir(parent)?;
    if let Ok(meta) = fs::symlink_metadata(out_path) {
        if meta.is_dir() {
            return Err(CommonError::InvalidPath {
                path: out_path.to_string_lossy().into_owned(),
                reason: "archive output path is a directory",
            });
        }
    }

    let (file, mut guard) = create_temp_sibling(parent, 0o666)?;
    let gz = GzBuilder::new()
        .mtime(0)
        .write(file, Compression::default());
    let mut builder = Builder::new(gz);
    builder.follow_symlinks(false);

    for entry in entries {
        let mut header = Header::new_gnu();
        header.set_uid(0);
        header.set_gid(0);
        header
            .set_username("")
            .map_err(|e| CommonError::Archive(format!("setting header username: {e}")))?;
        header
            .set_groupname("")
            .map_err(|e| CommonError::Archive(format!("setting header groupname: {e}")))?;
        header.set_mtime(0);
        header.set_mode(entry.mode);

        if entry.is_dir {
            header.set_entry_type(EntryType::Directory);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_data(&mut header, &entry.rel_str, std::io::empty())
                .map_err(|e| {
                    CommonError::Archive(format!("appending dir {:?}: {e}", entry.rel_str))
                })?;
        } else {
            let mut src_file = File::open(&entry.abs_path)
                .map_err(|e| CommonError::io(format!("opening {:?}", entry.abs_path), e))?;
            header.set_entry_type(EntryType::Regular);
            header.set_size(entry.size);
            header.set_cksum();
            builder
                .append_data(&mut header, &entry.rel_str, &mut src_file)
                .map_err(|e| {
                    CommonError::Archive(format!("appending file {:?}: {e}", entry.rel_str))
                })?;
        }
    }

    let gz = builder
        .into_inner()
        .map_err(|e| CommonError::Archive(format!("finalizing tar archive: {e}")))?;
    let file = gz
        .finish()
        .map_err(|e| CommonError::Archive(format!("finalizing gzip stream: {e}")))?;
    file.sync_all()
        .map_err(|e| CommonError::io("syncing archive temp file", e))?;
    let archive_len = file
        .metadata()
        .map_err(|e| CommonError::io("reading archive temp file metadata", e))?
        .len();
    drop(file);

    replace_file_atomic(guard.path(), out_path)?;
    guard.defuse();
    sync_parent_dir_best_effort(parent);
    Ok(archive_len)
}

fn validate_raw_header_path_bytes(raw: &[u8]) -> Result<()> {
    if raw.is_empty() {
        return Err(CommonError::UnsafeArchiveEntry {
            path: String::new(),
            reason: "empty raw header path".into(),
        });
    }
    if raw.iter().any(|&b| b == 0 || b < 0x20 || b == 0x7F) {
        return Err(CommonError::UnsafeArchiveEntry {
            path: String::from_utf8_lossy(raw).into_owned(),
            reason: "raw header path contains NUL or control character".into(),
        });
    }
    if raw.contains(&b'\\') {
        return Err(CommonError::UnsafeArchiveEntry {
            path: String::from_utf8_lossy(raw).into_owned(),
            reason: "raw header path contains backslash".into(),
        });
    }
    let lossy = String::from_utf8_lossy(raw);
    if is_windows_unc_path(&lossy)
        || raw.starts_with(b"/")
        || has_windows_drive_prefix(raw)
        || raw.contains(&b':')
    {
        return Err(CommonError::UnsafeArchiveEntry {
            path: lossy.into_owned(),
            reason: "raw header path is absolute, UNC, or contains ':'".into(),
        });
    }
    if raw.split(|&b| b == b'/').any(|comp| {
        if comp == b".." {
            return true;
        }
        if let Ok(seg) = std::str::from_utf8(comp) {
            return !seg.is_empty()
                && (has_alternate_data_stream(seg) || is_windows_reserved_name(seg));
        }
        false
    }) {
        return Err(CommonError::UnsafeArchiveEntry {
            path: lossy.into_owned(),
            reason: "raw header path contains '..' or Windows reserved/ADS component".into(),
        });
    }
    Ok(())
}

fn validate_effective_entry_path(path_bytes: &[u8], is_dir: bool) -> Result<PathBuf> {
    let text = std::str::from_utf8(path_bytes).map_err(|_| CommonError::UnsafeArchiveEntry {
        path: String::from_utf8_lossy(path_bytes).into_owned(),
        reason: "archive entry path is not valid UTF-8".into(),
    })?;
    if text.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(CommonError::UnsafeArchiveEntry {
            path: text.to_string(),
            reason: "archive entry path contains control character".into(),
        });
    }
    if !is_dir && path_bytes.ends_with(b"/") {
        return Err(CommonError::UnsafeArchiveEntry {
            path: text.to_string(),
            reason: "regular file entry path ends with '/'".into(),
        });
    }
    if !is_dir && (path_bytes == b"." || path_bytes.ends_with(b"/.")) {
        return Err(CommonError::UnsafeArchiveEntry {
            path: text.to_string(),
            reason: "regular file entry path must not target '.' or end with '/.'".into(),
        });
    }
    let normalized = validate_relative_path(text).map_err(|e| CommonError::UnsafeArchiveEntry {
        path: text.to_string(),
        reason: e.to_string(),
    })?;
    if !is_dir && normalized == Path::new(".") {
        return Err(CommonError::UnsafeArchiveEntry {
            path: text.to_string(),
            reason: "regular file entry cannot target '.'".into(),
        });
    }
    Ok(normalized)
}

fn create_dir_mode_700(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

fn seen_key(rel: &Path) -> String {
    let s = rel.to_string_lossy();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

fn ensure_safe_parent_dirs(
    canon_dst: &Path,
    rel: &Path,
    seen_files: &HashSet<String>,
    seen_dirs: &mut HashSet<String>,
    entry_label: &str,
) -> Result<PathBuf> {
    let mut cur_abs = canon_dst.to_path_buf();
    let mut cur_rel = PathBuf::new();

    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            let Component::Normal(seg) = comp else {
                continue;
            };
            cur_rel.push(seg);
            cur_abs.push(seg);
            let cur_key = seen_key(&cur_rel);

            if seen_files.contains(&cur_key) {
                return Err(CommonError::UnsafeArchiveEntry {
                    path: entry_label.to_string(),
                    reason: format!("ancestor {cur_rel:?} collides with regular file"),
                });
            }

            match fs::symlink_metadata(&cur_abs) {
                Ok(meta) if is_link_or_reparse(&meta) => {
                    return Err(CommonError::UnsafeArchiveEntry {
                        path: entry_label.to_string(),
                        reason: "pre-existing symlink or reparse point in destination path".into(),
                    });
                }
                Ok(meta) if !meta.is_dir() => {
                    return Err(CommonError::UnsafeArchiveEntry {
                        path: entry_label.to_string(),
                        reason: "destination ancestor is not a directory".into(),
                    });
                }
                Ok(_) => {
                    seen_dirs.insert(cur_key);
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    create_dir_mode_700(&cur_abs).map_err(|ce| {
                        CommonError::io(format!("creating directory {cur_abs:?}"), ce)
                    })?;
                    seen_dirs.insert(cur_key);
                }
                Err(e) => {
                    return Err(CommonError::io(
                        format!("inspecting destination ancestor {cur_abs:?}"),
                        e,
                    ));
                }
            }
        }
    }

    if let Some(name) = rel.file_name() {
        cur_abs.push(name);
    }
    if !is_contained_in_root(&cur_abs, canon_dst) {
        return Err(CommonError::PathEscape {
            path: entry_label.to_string(),
        });
    }
    Ok(cur_abs)
}

/// Securely extracts a `.tar.gz` reader into `dst_dir` with strict allowlist enforcement.
///
/// Never calls `tar::Archive::unpack` / `unpack_in`:
/// - Allows ONLY `Regular` and `Directory` entries (rejects symlinks, hardlinks, devices, FIFOs,
///   GNU sparse files, non-zero directory payloads, and any non-empty link target).
/// - Validates both raw header `path_bytes()` and effective PAX/GNU `path_bytes()`.
/// - Rejects duplicate regular files and file/dir conflicts, plus pre-existing symlinks/reparse
///   points in `dst_dir`.
/// - Streams regular files with `O_CREAT | O_EXCL | O_NOFOLLOW`, verifying cumulative size against
///   `max_total_bytes` BEFORE writing each chunk and stripping `0o7000` (suid/sgid/sticky) bits.
///
/// Note: If an error occurs mid-archive, previously extracted files may remain in `dst_dir`.
/// Callers should extract into a fresh temporary staging directory and discard it on error.
pub fn extract_tar_gz_reader<R: Read>(
    reader: R,
    dst_dir: &Path,
    max_total_bytes: u64,
) -> Result<Vec<ExtractedFile>> {
    ensure_dir(dst_dir)?;
    let canon_dst = canonicalize_clean(dst_dir)
        .map_err(|e| CommonError::io(format!("canonicalizing dst_dir {dst_dir:?}"), e))?;
    if !canon_dst.is_dir() {
        return Err(CommonError::InvalidPath {
            path: dst_dir.to_string_lossy().into_owned(),
            reason: "destination path is not a directory",
        });
    }

    let max_stream_bytes = max_total_bytes
        .saturating_mul(2)
        .saturating_add(METADATA_HEADROOM_BYTES);
    let stream_limit_hit = Rc::new(Cell::new(false));
    let limited_decoder = LimitedReader {
        inner: GzDecoder::new(reader),
        read_so_far: 0,
        limit: max_stream_bytes,
        hit_limit: Rc::clone(&stream_limit_hit),
    };

    let mut archive = Archive::new(limited_decoder);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_unpack_xattrs(false);
    archive.set_overwrite(false);

    let mut extracted = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut total_bytes: u64 = 0;
    let mut entry_count: usize = 0;
    let mut buf = vec![0u8; STREAM_BUFFER_SIZE];

    let entries = archive.entries().map_err(|e| {
        if stream_limit_hit.get() {
            CommonError::ArchiveLimitExceeded {
                limit_bytes: max_total_bytes,
            }
        } else {
            CommonError::Archive(format!("reading tar entries: {e}"))
        }
    })?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| {
            if stream_limit_hit.get() {
                CommonError::ArchiveLimitExceeded {
                    limit_bytes: max_total_bytes,
                }
            } else {
                CommonError::Archive(format!("reading tar entry header: {e}"))
            }
        })?;

        entry_count = entry_count.saturating_add(1);
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(CommonError::UnsafeArchiveEntry {
                path: String::new(),
                reason: format!("archive exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})"),
            });
        }

        let entry_type = entry.header().entry_type();
        let is_dir = match entry_type {
            EntryType::Regular => false,
            EntryType::Directory => true,
            other => {
                let raw_path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
                return Err(CommonError::UnsafeArchiveEntry {
                    path: raw_path,
                    reason: format!("disallowed archive entry type {other:?}"),
                });
            }
        };

        if let Some(link) = entry.link_name_bytes() {
            if !link.is_empty() {
                let raw_path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
                return Err(CommonError::UnsafeArchiveEntry {
                    path: raw_path,
                    reason: "unexpected non-empty link name on entry".into(),
                });
            }
        }
        if let Some(raw_link) = entry.header().link_name_bytes() {
            if !raw_link.is_empty() {
                let raw_path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
                return Err(CommonError::UnsafeArchiveEntry {
                    path: raw_path,
                    reason: "unexpected non-empty raw header link name".into(),
                });
            }
        }

        let raw_path_bytes = entry.header().path_bytes();
        validate_raw_header_path_bytes(&raw_path_bytes)?;
        let eff_path_bytes = entry.path_bytes().into_owned();
        if !is_dir {
            // GNU tar writes >100-byte paths into the 100-byte header name field truncated at
            // 100 bytes (or valid_up_to() in 97..=99 when a multi-byte UTF-8 char straddles 100)
            // alongside a GNULongName entry. Allow trailing '/' or '/.' only for that exact case.
            let is_valid_gnu_trunc_prefix = (97..=100).contains(&raw_path_bytes.len())
                && eff_path_bytes.len() > 100
                && eff_path_bytes.starts_with(raw_path_bytes.as_ref())
                && eff_path_bytes[raw_path_bytes.len()] != b'/'
                && !raw_path_bytes.ends_with(b"/./")
                && !raw_path_bytes.ends_with(b"//");
            if raw_path_bytes.as_ref() == b"."
                || ((raw_path_bytes.ends_with(b"/.") || raw_path_bytes.ends_with(b"/"))
                    && !is_valid_gnu_trunc_prefix)
            {
                return Err(CommonError::UnsafeArchiveEntry {
                    path: String::from_utf8_lossy(&raw_path_bytes).into_owned(),
                    reason:
                        "regular file raw header path must not target '.' or end with '/.' or '/'"
                            .into(),
                });
            }
        }
        let rel = validate_effective_entry_path(&eff_path_bytes, is_dir)?;
        let entry_label = rel.to_string_lossy().into_owned();

        let rel_key = seen_key(&rel);
        let header_size = entry
            .header()
            .size()
            .map_err(|e| CommonError::Archive(format!("reading size for {entry_label:?}: {e}")))?;

        if is_dir {
            if header_size != 0 {
                return Err(CommonError::UnsafeArchiveEntry {
                    path: entry_label,
                    reason: "directory entry must have zero payload size".into(),
                });
            }
            if rel == Path::new(".") {
                continue;
            }
        }

        let raw_mode = entry
            .header()
            .mode()
            .map_err(|e| CommonError::Archive(format!("reading mode for {entry_label:?}: {e}")))?;

        if is_dir {
            if seen_files.contains(&rel_key) {
                return Err(CommonError::UnsafeArchiveEntry {
                    path: entry_label,
                    reason: "directory conflicts with existing regular file entry".into(),
                });
            }
            let target = ensure_safe_parent_dirs(
                &canon_dst,
                &rel,
                &seen_files,
                &mut seen_dirs,
                &entry_label,
            )?;
            match fs::symlink_metadata(&target) {
                Ok(meta) if is_link_or_reparse(&meta) => {
                    return Err(CommonError::UnsafeArchiveEntry {
                        path: entry_label,
                        reason: "pre-existing symlink or reparse point at destination directory"
                            .into(),
                    });
                }
                Ok(meta) if !meta.is_dir() => {
                    return Err(CommonError::UnsafeArchiveEntry {
                        path: entry_label,
                        reason: "existing non-directory at destination directory path".into(),
                    });
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    create_dir_mode_700(&target)
                        .map_err(|ce| CommonError::io(format!("creating dir {target:?}"), ce))?;
                }
                Err(e) => {
                    return Err(CommonError::io(
                        format!("inspecting destination dir {target:?}"),
                        e,
                    ));
                }
            }
            #[cfg(unix)]
            {
                let safe_mode = (raw_mode & 0o777) | 0o700;
                fs::set_permissions(&target, fs::Permissions::from_mode(safe_mode)).map_err(
                    |e| CommonError::io(format!("setting dir permissions on {target:?}"), e),
                )?;
            }
            seen_dirs.insert(rel_key);
            continue;
        }

        // Regular file entry.
        if seen_files.contains(&rel_key) {
            return Err(CommonError::UnsafeArchiveEntry {
                path: entry_label,
                reason: "duplicate regular file entry".into(),
            });
        }
        if seen_dirs.contains(&rel_key) {
            return Err(CommonError::UnsafeArchiveEntry {
                path: entry_label,
                reason: "regular file conflicts with directory entry".into(),
            });
        }

        let remaining =
            max_total_bytes
                .checked_sub(total_bytes)
                .ok_or(CommonError::ArchiveLimitExceeded {
                    limit_bytes: max_total_bytes,
                })?;
        if header_size > remaining {
            return Err(CommonError::ArchiveLimitExceeded {
                limit_bytes: max_total_bytes,
            });
        }

        let target =
            ensure_safe_parent_dirs(&canon_dst, &rel, &seen_files, &mut seen_dirs, &entry_label)?;
        if let Ok(meta) = fs::symlink_metadata(&target) {
            let reason = if is_link_or_reparse(&meta) {
                "pre-existing symlink or reparse point at destination file"
            } else {
                "destination file already exists"
            };
            return Err(CommonError::UnsafeArchiveEntry {
                path: entry_label,
                reason: reason.into(),
            });
        }

        let mut open_opts = OpenOptions::new();
        open_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            open_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut out_file = open_opts
            .open(&target)
            .map_err(|e| CommonError::io(format!("creating extracted file {target:?}"), e))?;

        let mut hasher = Sha256::new();
        let mut entry_bytes: u64 = 0;
        let read_limit = remaining.saturating_add(1);
        let mut bounded_entry = (&mut entry).take(read_limit);

        loop {
            match bounded_entry.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk_len = n as u64;
                    entry_bytes = entry_bytes.checked_add(chunk_len).ok_or(
                        CommonError::ArchiveLimitExceeded {
                            limit_bytes: max_total_bytes,
                        },
                    )?;
                    let next_total = total_bytes.checked_add(chunk_len).ok_or(
                        CommonError::ArchiveLimitExceeded {
                            limit_bytes: max_total_bytes,
                        },
                    )?;
                    if next_total > max_total_bytes {
                        drop(out_file);
                        let _ = fs::remove_file(&target);
                        return Err(CommonError::ArchiveLimitExceeded {
                            limit_bytes: max_total_bytes,
                        });
                    }
                    if let Err(e) = out_file.write_all(&buf[..n]) {
                        drop(out_file);
                        let _ = fs::remove_file(&target);
                        return Err(CommonError::io(format!("writing {target:?}"), e));
                    }
                    hasher.update(&buf[..n]);
                    total_bytes = next_total;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(out_file);
                    let _ = fs::remove_file(&target);
                    return if stream_limit_hit.get() {
                        Err(CommonError::ArchiveLimitExceeded {
                            limit_bytes: max_total_bytes,
                        })
                    } else {
                        Err(CommonError::Archive(format!(
                            "reading archive file {entry_label:?}: {e}"
                        )))
                    };
                }
            }
        }

        if entry_bytes != header_size {
            drop(out_file);
            let _ = fs::remove_file(&target);
            return Err(CommonError::Archive(format!(
                "truncated archive entry {entry_label:?}: expected {header_size} bytes, got {entry_bytes}"
            )));
        }

        let safe_mode = raw_mode & 0o777;
        #[cfg(unix)]
        out_file
            .set_permissions(fs::Permissions::from_mode(safe_mode))
            .map_err(|e| CommonError::io(format!("setting file mode on {target:?}"), e))?;
        drop(out_file);

        let digest: [u8; 32] = hasher.finalize().into();
        seen_files.insert(rel_key);
        extracted.push(ExtractedFile {
            path: rel,
            size: entry_bytes,
            mode: safe_mode,
            sha256: hex_encode(&digest),
        });
    }

    // Drain gzip trailer/EOF blocks (bounded) to verify CRC32 and detect truncation.
    let mut inner = archive.into_inner();
    let mut tail_read: u64 = 0;
    loop {
        match inner.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                tail_read = tail_read.saturating_add(n as u64);
                if tail_read > MAX_TRAILING_GZIP_BYTES {
                    return Err(CommonError::ArchiveLimitExceeded {
                        limit_bytes: max_total_bytes,
                    });
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return if stream_limit_hit.get() {
                    Err(CommonError::ArchiveLimitExceeded {
                        limit_bytes: max_total_bytes,
                    })
                } else {
                    Err(CommonError::Archive(format!("verifying gzip trailer: {e}")))
                };
            }
        }
    }

    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use flate2::write::GzEncoder;
    use tempfile::TempDir;

    use crate::crypto::sha256_file;

    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn build_tar_gz_bytes<F>(populate: F) -> Vec<u8>
    where
        F: FnOnce(&mut Builder<GzEncoder<Vec<u8>>>),
    {
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = Builder::new(enc);
        populate(&mut builder);
        let enc = builder.into_inner().unwrap();
        enc.finish().unwrap()
    }

    fn append_raw_bytes_header(
        builder: &mut Builder<GzEncoder<Vec<u8>>>,
        raw_path: &[u8],
        entry_type: EntryType,
        mode: u32,
        data: &[u8],
        link_name: Option<&[u8]>,
    ) {
        let mut header = Header::new_gnu();
        header.set_entry_type(entry_type);
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);

        let raw = header.as_mut_bytes();
        raw[0..100].fill(0);
        raw[0..raw_path.len().min(100)].copy_from_slice(&raw_path[..raw_path.len().min(100)]);
        if let Some(link) = link_name {
            raw[157..257].fill(0);
            raw[157..157 + link.len().min(100)].copy_from_slice(&link[..link.len().min(100)]);
        }
        header.set_cksum();
        builder.append(&header, Cursor::new(data)).unwrap();
    }

    #[test]
    fn round_trip_determinism_exec_bit_empty_dir_and_long_path() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::create_dir_all(src.join("empty_dir")).unwrap();
        fs::write(src.join("hello.txt"), b"Xin chao CodeNova!").unwrap();
        let bin_path = src.join("bin/codenova");
        fs::write(&bin_path, b"#!/bin/sh\necho hi\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).unwrap();

        // >120-byte nested path (including a '/' close to byte 100) to test GNU long name round-trip.
        let long_rel = format!(
            "{}/{}/very_long_filename_beyond_120_bytes_payload.txt",
            "d".repeat(50),
            "e".repeat(49)
        );
        assert!(long_rel.len() > 120);
        let long_full = src.join(&long_rel);
        fs::create_dir_all(long_full.parent().unwrap()).unwrap();
        fs::write(&long_full, b"long-path-content").unwrap();

        let out1 = tmp.path().join("a1.tar.gz");
        let out2 = tmp.path().join("a2.tar.gz");
        let len1 = create_tar_gz(&src, &out1).unwrap();
        let len2 = create_tar_gz(&src, &out2).unwrap();
        assert_eq!(len1, len2);
        assert_eq!(fs::read(&out1).unwrap(), fs::read(&out2).unwrap());

        let dst = tmp.path().join("dst");
        let bytes = fs::read(&out1).unwrap();
        let extracted = extract_tar_gz_reader(Cursor::new(bytes), &dst, 1024 * 1024).unwrap();
        assert_eq!(extracted.len(), 3);
        assert!(dst.join("empty_dir").is_dir());
        assert_eq!(fs::read(dst.join(&long_rel)).unwrap(), b"long-path-content");

        let bin_entry = extracted
            .iter()
            .find(|f| f.path == Path::new("bin/codenova"))
            .unwrap();
        #[cfg(unix)]
        assert_eq!(bin_entry.mode, 0o755);
        #[cfg(not(unix))]
        assert_eq!(bin_entry.mode, 0o644);
        assert_eq!(
            bin_entry.sha256,
            hex_encode(&sha256_file(&dst.join("bin/codenova")).unwrap())
        );
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(dst.join("bin/codenova"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );

        // Empty directory round-trip.
        let empty_src = tmp.path().join("only_empty");
        fs::create_dir(&empty_src).unwrap();
        let empty_arc = tmp.path().join("empty.tar.gz");
        create_tar_gz(&empty_src, &empty_arc).unwrap();
        let empty_dst = tmp.path().join("empty_dst");
        let empty_out =
            extract_tar_gz_reader(File::open(&empty_arc).unwrap(), &empty_dst, 1024).unwrap();
        assert!(empty_out.is_empty());
    }

    #[test]
    fn create_rejects_self_inclusion_and_source_symlink() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), b"ok").unwrap();

        assert!(matches!(
            create_tar_gz(&src, &src.join("nested/out.tar.gz")),
            Err(CommonError::InvalidArgument(_))
        ));

        // Self-inclusion bypass through non-existent directory + '..' must be rejected
        // BEFORE creating other/missing or overwriting src/a.txt.
        let other = tmp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        let bypass_new = other.join("missing/../../src/bypass.tar.gz");
        assert!(matches!(
            create_tar_gz(&src, &bypass_new),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(!src.join("bypass.tar.gz").exists());
        assert!(!other.join("missing").exists());

        let bypass_overwrite = other.join("missing/../../src/a.txt");
        assert!(matches!(
            create_tar_gz(&src, &bypass_overwrite),
            Err(CommonError::InvalidArgument(_))
        ));
        assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"ok");
        assert!(!other.join("missing").exists());

        #[cfg(unix)]
        {
            // Self-inclusion bypass via symlink-after-'..' must be rejected before creating
            // other/missing or writing through src_sym into src.
            let src_sym = tmp.path().join("src_sym");
            symlink(&src, &src_sym).unwrap();
            let bypass_sym = other.join("missing/../../src_sym/out.tar.gz");
            assert!(matches!(
                create_tar_gz(&src, &bypass_sym),
                Err(CommonError::InvalidArgument(_))
            ));
            assert!(!src.join("out.tar.gz").exists());
            assert!(!other.join("missing").exists());

            symlink(src.join("a.txt"), src.join("sym")).unwrap();
            assert!(matches!(
                create_tar_gz(&src, &tmp.path().join("out.tar.gz")),
                Err(CommonError::UnsafeArchiveEntry { .. })
            ));
        }
    }

    #[test]
    fn extract_rejects_malicious_paths_types_and_conflicts() {
        let bad_cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "parent traversal",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"../evil", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "nested parent traversal",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"a/../../evil",
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "absolute path",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"/etc/passwd",
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "backslash path",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"a\\b", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "drive prefix",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"C:evil", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "unc path",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"//server/share/evil",
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "ads stream",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"main.cpp:Zone.Identifier",
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "windows reserved name",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"src/CON.txt",
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "raw ../x with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"15 path=safe.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"../x", EntryType::Regular, 0o644, b"boom", None);
                }),
            ),
            (
                "symlink",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"link",
                        EntryType::Symlink,
                        0o777,
                        b"",
                        Some(b"/etc/passwd"),
                    );
                }),
            ),
            (
                "hardlink",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        b"hard",
                        EntryType::Link,
                        0o644,
                        b"",
                        Some(b"a.txt"),
                    );
                }),
            ),
            (
                "fifo",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"pipe", EntryType::Fifo, 0o644, b"", None);
                }),
            ),
            (
                "char device",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"chr", EntryType::Char, 0o600, b"", None);
                }),
            ),
            (
                "block device",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"blk", EntryType::Block, 0o600, b"", None);
                }),
            ),
            (
                "gnu sparse",
                build_tar_gz_bytes(|b| {
                    let mut h = Header::new_gnu();
                    h.set_entry_type(EntryType::GNUSparse);
                    h.set_mode(0o644);
                    h.set_size(0);
                    h.set_uid(0);
                    h.set_gid(0);
                    h.set_mtime(0);
                    let raw = h.as_mut_bytes();
                    raw[0..2].copy_from_slice(b"sp");
                    // Set valid GNU real_size octal field (offset 483..495) so tar::Archive
                    // yields the entry to our allowlist check instead of failing header parse.
                    raw[483..494].copy_from_slice(b"00000000000");
                    raw[494] = 0;
                    h.set_cksum();
                    b.append(&h, Cursor::new(&[] as &[u8])).unwrap();
                }),
            ),
            (
                "duplicate ./a and a",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"./a", EntryType::Regular, 0o644, b"1", None);
                    append_raw_bytes_header(b, b"a", EntryType::Regular, 0o644, b"2", None);
                }),
            ),
            (
                "file/dir conflict",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"item", EntryType::Directory, 0o755, b"", None);
                    append_raw_bytes_header(b, b"item", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "regular dir/.",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"dir/.", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "regular a/b/.",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"a/b/.", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/. with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"17 path=safe.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/.", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "effective PAX dir/.",
                build_tar_gz_bytes(|b| {
                    let pax = b"14 path=dir/.\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"safe.txt", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/./ with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"15 path=ok.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/./", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/.// with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"15 path=ok.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/.//", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/ with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"15 path=ok.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw ./ with safe PAX override",
                build_tar_gz_bytes(|b| {
                    let pax = b"15 path=ok.txt\n";
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"./", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/./ with safe GNU LongName override",
                build_tar_gz_bytes(|b| {
                    let long_name = b"ok.txt\0";
                    let mut lh = Header::new_gnu();
                    lh.set_entry_type(EntryType::GNULongName);
                    lh.set_size(long_name.len() as u64);
                    lh.set_mode(0o644);
                    lh.set_cksum();
                    b.append(&lh, Cursor::new(long_name.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/./", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "raw dir/ with safe GNU LongName override",
                build_tar_gz_bytes(|b| {
                    let long_name = b"ok.txt\0";
                    let mut lh = Header::new_gnu();
                    lh.set_entry_type(EntryType::GNULongName);
                    lh.set_size(long_name.len() as u64);
                    lh.set_mode(0o644);
                    lh.set_cksum();
                    b.append(&lh, Cursor::new(long_name.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"dir/", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
        ];

        for (label, bytes) in bad_cases {
            let dst = TempDir::new().unwrap();
            let res = extract_tar_gz_reader(Cursor::new(bytes), dst.path(), 1024 * 1024);
            assert!(
                matches!(res, Err(CommonError::UnsafeArchiveEntry { .. })),
                "case {label:?} expected UnsafeArchiveEntry, got {res:?}"
            );
        }

        // Directory entries './' and 'dir/.' remain accepted when payload size is 0.
        let ok_dirs = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(b, b"./", EntryType::Directory, 0o755, b"", None);
            append_raw_bytes_header(b, b"dir/.", EntryType::Directory, 0o755, b"", None);
        });
        let dst_ok_dirs = TempDir::new().unwrap();
        assert!(extract_tar_gz_reader(Cursor::new(ok_dirs), dst_ok_dirs.path(), 1024).is_ok());
        assert!(dst_ok_dirs.path().join("dir").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn extract_rejects_preexisting_symlink_and_strips_special_mode_bits() {
        let tmp = TempDir::new().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.txt");
        fs::write(&victim, b"untouched").unwrap();

        let dst_link = tmp.path().join("dst_link");
        fs::create_dir_all(&dst_link).unwrap();
        symlink(&outside, dst_link.join("sub")).unwrap();

        let arc = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(
                b,
                b"sub/victim.txt",
                EntryType::Regular,
                0o644,
                b"overwritten",
                None,
            );
        });
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(arc), &dst_link, 1024 * 1024),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");

        // Special bits (setuid/setgid/sticky) must be stripped.
        let dst_modes = TempDir::new().unwrap();
        let suid_arc = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(b, b"suid_bin", EntryType::Regular, 0o4755, b"bin", None);
            append_raw_bytes_header(b, b"sgid_bin", EntryType::Regular, 0o6755, b"bin", None);
            append_raw_bytes_header(b, b"sticky_dir", EntryType::Directory, 0o1777, b"", None);
        });
        let files =
            extract_tar_gz_reader(Cursor::new(suid_arc), dst_modes.path(), 1024 * 1024).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            fs::metadata(dst_modes.path().join("suid_bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o0755
        );
        assert_eq!(
            fs::metadata(dst_modes.path().join("sgid_bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o0755
        );
        assert_eq!(
            fs::metadata(dst_modes.path().join("sticky_dir"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o0777
        );
    }

    #[test]
    fn extract_enforces_bomb_limit_exact_boundary_and_truncated_gzip() {
        // 5 MiB of zeros compresses tiny, must fail ArchiveLimitExceeded at 64 KiB cap.
        let bomb = build_tar_gz_bytes(|b| {
            let data = vec![0u8; 5 * 1024 * 1024];
            append_raw_bytes_header(b, b"zeros.bin", EntryType::Regular, 0o644, &data, None);
        });
        let dst_bomb = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(&bomb), dst_bomb.path(), 64 * 1024),
            Err(CommonError::ArchiveLimitExceeded { .. })
        ));

        // Exact boundary: 100 bytes succeeds with limit 100, fails with limit 99.
        let exact = build_tar_gz_bytes(|b| {
            let data = vec![b'q'; 100];
            append_raw_bytes_header(b, b"q.bin", EntryType::Regular, 0o644, &data, None);
        });
        let dst_ok = TempDir::new().unwrap();
        assert!(extract_tar_gz_reader(Cursor::new(&exact), dst_ok.path(), 100).is_ok());
        let dst_over = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(&exact), dst_over.path(), 99),
            Err(CommonError::ArchiveLimitExceeded { .. })
        ));

        // Forged small header followed by >1 MiB trailing zero bomb.
        let trailing_bomb = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(b, b"small.txt", EntryType::Regular, 0o644, b"ok", None);
            let inner = b.get_mut();
            inner.write_all(&vec![0u8; 1024 * 1024 + 4096]).unwrap();
        });
        let dst_tail = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(&trailing_bomb), dst_tail.path(), 64 * 1024),
            Err(CommonError::ArchiveLimitExceeded { .. })
        ));

        // Truncated gzip stream.
        let trunc = &exact[..exact.len() - 6];
        let dst_trunc = TempDir::new().unwrap();
        assert!(extract_tar_gz_reader(Cursor::new(trunc), dst_trunc.path(), 1024).is_err());
    }

    #[test]
    fn extract_rejects_multibyte_verbatim_paths_without_panic() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "raw //?/aệ",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        "//?/aệ".as_bytes(),
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "raw //?/😀",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(
                        b,
                        "//?/😀".as_bytes(),
                        EntryType::Regular,
                        0o644,
                        b"x",
                        None,
                    );
                }),
            ),
            (
                "raw non-utf8 //?/a\\xff",
                build_tar_gz_bytes(|b| {
                    append_raw_bytes_header(b, b"//?/a\xff", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "USTAR prefix+name //?/a + ệ",
                build_tar_gz_bytes(|b| {
                    let mut h = Header::new_ustar();
                    h.set_entry_type(EntryType::Regular);
                    h.set_mode(0o644);
                    h.set_size(1);
                    h.set_uid(0);
                    h.set_gid(0);
                    h.set_mtime(0);
                    let raw = h.as_mut_bytes();
                    raw[0..100].fill(0);
                    let name = "ệ".as_bytes();
                    raw[0..name.len()].copy_from_slice(name);
                    raw[345..500].fill(0);
                    let prefix = b"//?/a";
                    raw[345..345 + prefix.len()].copy_from_slice(prefix);
                    h.set_cksum();
                    b.append(&h, Cursor::new(b"x".as_slice())).unwrap();
                }),
            ),
            (
                "PAX path=//?/aệ",
                build_tar_gz_bytes(|b| {
                    let rec = "path=//?/aệ\n";
                    let mut total = rec.len() + 2;
                    while format!("{total} {rec}").len() != total {
                        total = format!("{total} {rec}").len();
                    }
                    let pax = format!("{total} {rec}");
                    let mut ph = Header::new_gnu();
                    ph.set_entry_type(EntryType::XHeader);
                    ph.set_size(pax.len() as u64);
                    ph.set_mode(0o644);
                    ph.set_cksum();
                    b.append(&ph, Cursor::new(pax.as_bytes())).unwrap();
                    append_raw_bytes_header(b, b"safe.txt", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
            (
                "GNU LongName //?/aệ",
                build_tar_gz_bytes(|b| {
                    let long_name = b"//?/a\xe1\xbb\x87\0";
                    let mut lh = Header::new_gnu();
                    lh.set_entry_type(EntryType::GNULongName);
                    lh.set_size(long_name.len() as u64);
                    lh.set_mode(0o644);
                    lh.set_cksum();
                    b.append(&lh, Cursor::new(long_name.as_slice())).unwrap();
                    append_raw_bytes_header(b, b"safe", EntryType::Regular, 0o644, b"x", None);
                }),
            ),
        ];

        for (label, bytes) in cases {
            let dst = TempDir::new().unwrap();
            let res = extract_tar_gz_reader(Cursor::new(bytes), dst.path(), 1024 * 1024);
            assert!(
                matches!(res, Err(CommonError::UnsafeArchiveEntry { .. })),
                "case {label:?} expected UnsafeArchiveEntry, got {res:?}"
            );
        }
    }

    #[test]
    fn extract_rejects_nonzero_dir_payload_and_truncated_entry() {
        let dir_bomb = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(b, b"dir/", EntryType::Directory, 0o755, b"junk", None);
        });
        let dst_dir = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(dir_bomb), dst_dir.path(), 1024 * 1024),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));

        let dot_dir_bomb = build_tar_gz_bytes(|b| {
            append_raw_bytes_header(b, b"./", EntryType::Directory, 0o755, b"junk", None);
        });
        let dst_dot = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(dot_dir_bomb), dst_dot.path(), 1024 * 1024),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));

        // Raw tar header claiming 100 bytes followed immediately by premature EOF inside gzip.
        let mut h = Header::new_gnu();
        h.set_entry_type(EntryType::Regular);
        h.set_mode(0o644);
        h.set_size(100);
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(0);
        let raw = h.as_mut_bytes();
        raw[0..9].copy_from_slice(b"short.txt");
        h.set_cksum();

        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(h.as_bytes()).unwrap();
        enc.write_all(b"only-ten!!").unwrap();
        let trunc_entry_gz = enc.finish().unwrap();

        let dst_trunc = TempDir::new().unwrap();
        let res = extract_tar_gz_reader(Cursor::new(trunc_entry_gz), dst_trunc.path(), 1024);
        assert!(
            matches!(res, Err(CommonError::Archive(_))),
            "expected Archive error on truncated entry payload, got {res:?}"
        );
        assert!(!dst_trunc.path().join("short.txt").exists());
    }

    #[test]
    fn gnu_trunc_boundary_roundtrip_and_malicious_rejection() {
        // (a) Valid >100-byte path with '/' at byte index 99.
        let slash_at_99 = format!("{}/{}/file.txt", "d".repeat(50), "e".repeat(48));
        assert_eq!(slash_at_99.as_bytes()[99], b'/');
        assert!(slash_at_99.len() > 100);

        // (b) Valid Vietnamese UTF-8 char ('ệ', 3 bytes) straddling byte 100 right after '/'.
        let utf8_after_slash = format!("{}/ệ{}.txt", "d".repeat(97), "a".repeat(10));
        assert_eq!(utf8_after_slash.as_bytes()[97], b'/');
        assert!(utf8_after_slash.len() > 100);

        // (c) Valid dotfile where "/." falls at bytes 98..100.
        let dotfile_at_100 = format!("{}/.hidden_{}.txt", "d".repeat(98), "a".repeat(10));
        assert_eq!(&dotfile_at_100.as_bytes()[98..100], b"/.");
        assert!(dotfile_at_100.len() > 100);

        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        for (rel, payload) in [
            (&slash_at_99, b"slash99".as_slice()),
            (&utf8_after_slash, b"viet-utf8".as_slice()),
            (&dotfile_at_100, b"dotfile100".as_slice()),
        ] {
            let full = src.join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, payload).unwrap();
        }
        let arc = tmp.path().join("valid.tar.gz");
        create_tar_gz(&src, &arc).unwrap();
        let dst = tmp.path().join("dst");
        let extracted =
            extract_tar_gz_reader(File::open(&arc).unwrap(), &dst, 1024 * 1024).unwrap();
        assert_eq!(extracted.len(), 3);
        assert_eq!(fs::read(dst.join(&slash_at_99)).unwrap(), b"slash99");
        assert_eq!(fs::read(dst.join(&utf8_after_slash)).unwrap(), b"viet-utf8");
        assert_eq!(fs::read(dst.join(&dotfile_at_100)).unwrap(), b"dotfile100");

        // (d) Malicious 100-byte raw path ending in '/' with mismatched PAX path="ok.txt".
        let raw_100_slash = format!("{}/", "a".repeat(99));
        assert_eq!(raw_100_slash.len(), 100);
        let bad_pax = build_tar_gz_bytes(|b| {
            let rec = "path=ok.txt\n";
            let mut total = rec.len() + 2;
            while format!("{total} {rec}").len() != total {
                total = format!("{total} {rec}").len();
            }
            let pax = format!("{total} {rec}");
            let mut ph = Header::new_gnu();
            ph.set_entry_type(EntryType::XHeader);
            ph.set_size(pax.len() as u64);
            ph.set_mode(0o644);
            ph.set_cksum();
            b.append(&ph, Cursor::new(pax.as_bytes())).unwrap();
            append_raw_bytes_header(
                b,
                raw_100_slash.as_bytes(),
                EntryType::Regular,
                0o644,
                b"x",
                None,
            );
        });
        let dst_pax = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(Cursor::new(bad_pax), dst_pax.path(), 1024 * 1024),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));

        // (e) Malicious 100-byte raw path ending in '/' with mismatched GNU LongName "ok.txt".
        let bad_gnu_mismatch = build_tar_gz_bytes(|b| {
            let long_name = b"ok.txt\0";
            let mut lh = Header::new_gnu();
            lh.set_entry_type(EntryType::GNULongName);
            lh.set_size(long_name.len() as u64);
            lh.set_mode(0o644);
            lh.set_cksum();
            b.append(&lh, Cursor::new(long_name.as_slice())).unwrap();
            append_raw_bytes_header(
                b,
                raw_100_slash.as_bytes(),
                EntryType::Regular,
                0o644,
                b"x",
                None,
            );
        });
        let dst_gnu_mismatch = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(
                Cursor::new(bad_gnu_mismatch),
                dst_gnu_mismatch.path(),
                1024 * 1024
            ),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));

        // (f) Malicious 100-byte raw path ending in '/./' with matching GNU LongName.
        let raw_100_dot_slash = format!("{}/./", "b".repeat(97));
        assert_eq!(raw_100_dot_slash.len(), 100);
        let matching_long = format!("{raw_100_dot_slash}evil.txt\0");
        let bad_dot_slash = build_tar_gz_bytes(|b| {
            let mut lh = Header::new_gnu();
            lh.set_entry_type(EntryType::GNULongName);
            lh.set_size(matching_long.len() as u64);
            lh.set_mode(0o644);
            lh.set_cksum();
            b.append(&lh, Cursor::new(matching_long.as_bytes()))
                .unwrap();
            append_raw_bytes_header(
                b,
                raw_100_dot_slash.as_bytes(),
                EntryType::Regular,
                0o644,
                b"x",
                None,
            );
        });
        let dst_dot_slash = TempDir::new().unwrap();
        assert!(matches!(
            extract_tar_gz_reader(
                Cursor::new(bad_dot_slash),
                dst_dot_slash.path(),
                1024 * 1024
            ),
            Err(CommonError::UnsafeArchiveEntry { .. })
        ));
    }
}
