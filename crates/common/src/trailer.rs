use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use sha2::{Digest, Sha256};

use crate::crypto::{constant_time_eq, hex_encode, STREAM_BUFFER_SIZE};
use crate::error::{CommonError, Result};
use crate::fs_safe::{
    canonicalize_clean, create_temp_sibling, ensure_dir, parent_dir_or_dot, replace_file_atomic,
    resolve_noncreating_path, sync_parent_dir_best_effort,
};
use crate::version::{validate_version_str, CODENOVA_MAGIC, TRAILER_SIZE, TRAILER_VERSION_LEN};

const _: () = assert!(8 + 32 + TRAILER_VERSION_LEN + 8 == TRAILER_SIZE);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerTrailer {
    pub payload_size: u64,
    pub sha256: [u8; 32],
    pub version: String,
    pub magic: [u8; 8],
}

impl InstallerTrailer {
    pub fn to_bytes(&self) -> Result<[u8; TRAILER_SIZE]> {
        if self.payload_size == 0 {
            return Err(CommonError::InvalidTrailer(
                "payload_size must be greater than 0".into(),
            ));
        }
        if &self.magic != CODENOVA_MAGIC {
            return Err(CommonError::InvalidTrailer("invalid magic bytes".into()));
        }
        validate_version_str(&self.version)
            .map_err(|e| CommonError::InvalidTrailer(e.to_string()))?;

        let mut buf = [0u8; TRAILER_SIZE];
        buf[0..8].copy_from_slice(&self.payload_size.to_le_bytes());
        buf[8..40].copy_from_slice(&self.sha256);
        let ver = self.version.as_bytes();
        buf[40..40 + ver.len()].copy_from_slice(ver);
        buf[56..64].copy_from_slice(&self.magic);
        Ok(buf)
    }

    pub fn from_bytes(buf: &[u8; TRAILER_SIZE]) -> Result<Self> {
        let magic: [u8; 8] = buf[56..64].try_into().expect("fixed 8-byte slice");
        if &magic != CODENOVA_MAGIC {
            return Err(CommonError::InvalidTrailer("magic mismatch".into()));
        }

        let ver_field = &buf[40..56];
        let first_nul = ver_field
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(TRAILER_VERSION_LEN);
        let (ver_bytes, padding) = ver_field.split_at(first_nul);
        if ver_bytes.is_empty() {
            return Err(CommonError::InvalidTrailer("empty version field".into()));
        }
        if !ver_bytes.iter().all(|b| b.is_ascii_graphic()) {
            return Err(CommonError::InvalidTrailer(
                "version field contains non-ASCII or control bytes".into(),
            ));
        }
        if !padding.iter().all(|&b| b == 0) {
            return Err(CommonError::InvalidTrailer(
                "version field contains non-NUL trailing padding".into(),
            ));
        }
        let version = std::str::from_utf8(ver_bytes)
            .expect("ASCII graphic bytes are valid UTF-8")
            .to_string();

        let payload_size = u64::from_le_bytes(buf[0..8].try_into().expect("fixed 8-byte slice"));
        if payload_size == 0 {
            return Err(CommonError::InvalidTrailer("payload_size is zero".into()));
        }
        let sha256: [u8; 32] = buf[8..40].try_into().expect("fixed 32-byte slice");

        Ok(Self {
            payload_size,
            sha256,
            version,
            magic,
        })
    }

    pub fn sha256_hex(&self) -> String {
        hex_encode(&self.sha256)
    }
}

/// Reads and verifies the 64-byte EOF trailer and streaming payload SHA-256 BEFORE returning.
///
/// Returns `(trailer, stub_end)` where payload bytes occupy `[stub_end, stub_end + payload_size)`.
/// `stub_end == 0` is permitted to support empty-stub bundles/tests.
/// Rejects non-regular files (including FIFOs/named pipes) before opening and uses `O_NONBLOCK`
/// on Unix so a TOCTOU swap to a FIFO cannot block indefinitely.
pub fn read_and_verify_trailer(path: &Path) -> Result<(InstallerTrailer, u64)> {
    let pre_meta =
        fs::metadata(path).map_err(|e| CommonError::io(format!("stat bundle {path:?}"), e))?;
    if !pre_meta.is_file() {
        return Err(CommonError::InvalidTrailer(
            "bundle path is not a regular file".into(),
        ));
    }

    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    open_opts.custom_flags(libc::O_NONBLOCK);
    let mut file = open_opts
        .open(path)
        .map_err(|e| CommonError::io(format!("opening bundle {path:?}"), e))?;
    let meta = file
        .metadata()
        .map_err(|e| CommonError::io(format!("stat bundle {path:?}"), e))?;
    if !meta.is_file() {
        return Err(CommonError::InvalidTrailer(
            "bundle path is not a regular file".into(),
        ));
    }

    let file_len = meta.len();
    let trailer_len = TRAILER_SIZE as u64;
    if file_len < trailer_len {
        return Err(CommonError::InvalidTrailer(
            "file is smaller than 64-byte trailer".into(),
        ));
    }

    let data_end = file_len - trailer_len;
    file.seek(SeekFrom::Start(data_end))
        .map_err(|e| CommonError::io(format!("seeking trailer in {path:?}"), e))?;
    let mut trailer_buf = [0u8; TRAILER_SIZE];
    file.read_exact(&mut trailer_buf)
        .map_err(|e| CommonError::io(format!("reading trailer from {path:?}"), e))?;

    let trailer = InstallerTrailer::from_bytes(&trailer_buf)?;
    let stub_end = data_end
        .checked_sub(trailer.payload_size)
        .ok_or_else(|| CommonError::InvalidTrailer("payload_size exceeds file bounds".into()))?;

    file.seek(SeekFrom::Start(stub_end))
        .map_err(|e| CommonError::io(format!("seeking payload in {path:?}"), e))?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUFFER_SIZE];
    let mut remaining = trailer.payload_size;
    let mut hashed: u64 = 0;

    while remaining > 0 {
        let want = buf
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        match file.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(CommonError::IntegrityMismatch(format!(
                    "payload truncated: expected {} bytes, read {hashed}",
                    trailer.payload_size
                )));
            }
            Ok(n) => {
                hasher.update(&buf[..n]);
                hashed = hashed.saturating_add(n as u64);
                remaining -= n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(CommonError::io(format!("hashing payload in {path:?}"), e)),
        }
    }

    let computed: [u8; 32] = hasher.finalize().into();
    if !constant_time_eq(&computed, &trailer.sha256) {
        return Err(CommonError::IntegrityMismatch(
            "payload SHA-256 mismatch".into(),
        ));
    }

    Ok((trailer, stub_end))
}

/// Atomically writes `[stub][payload][64-byte trailer]` to `out` with executable mode `0o755`.
///
/// The embedded trailer SHA-256 covers payload bytes `[stub_end, stub_end + payload_size)`.
/// Full-file integrity (including stub bytes) is covered externally by `SHA256SUMS.txt`.
pub fn write_installer_bundle(
    stub: &Path,
    payload: &Path,
    version: &str,
    out: &Path,
) -> Result<InstallerTrailer> {
    validate_version_str(version)?;
    if out.as_os_str().is_empty() || out.file_name().is_none() {
        return Err(CommonError::InvalidPath {
            path: out.to_string_lossy().into_owned(),
            reason: "bundle output path must specify a filename",
        });
    }

    let stub_meta =
        fs::metadata(stub).map_err(|e| CommonError::io(format!("stat stub {stub:?}"), e))?;
    if !stub_meta.is_file() {
        return Err(CommonError::InvalidArgument(
            "stub path must be a regular file".into(),
        ));
    }
    let payload_meta = fs::metadata(payload)
        .map_err(|e| CommonError::io(format!("stat payload {payload:?}"), e))?;
    if !payload_meta.is_file() {
        return Err(CommonError::InvalidArgument(
            "payload path must be a regular file".into(),
        ));
    }
    let expected_payload_len = payload_meta.len();
    if expected_payload_len == 0 {
        return Err(CommonError::InvalidArgument(
            "payload file must not be empty".into(),
        ));
    }

    let canon_stub = canonicalize_clean(stub)
        .map_err(|e| CommonError::io(format!("canonicalizing stub {stub:?}"), e))?;
    let canon_payload = canonicalize_clean(payload)
        .map_err(|e| CommonError::io(format!("canonicalizing payload {payload:?}"), e))?;

    if let Ok(meta) = fs::symlink_metadata(out) {
        if meta.is_dir() {
            return Err(CommonError::InvalidPath {
                path: out.to_string_lossy().into_owned(),
                reason: "bundle output path is a directory",
            });
        }
    }
    if let Some(resolved_out) = resolve_noncreating_path(out)? {
        if resolved_out == canon_stub || resolved_out == canon_payload {
            return Err(CommonError::InvalidArgument(
                "bundle output path must not alias stub or payload".into(),
            ));
        }
    }

    let parent = parent_dir_or_dot(out);
    ensure_dir(parent)?;

    let mut stub_file = File::open(&canon_stub)
        .map_err(|e| CommonError::io(format!("opening stub {stub:?}"), e))?;
    let mut payload_file = File::open(&canon_payload)
        .map_err(|e| CommonError::io(format!("opening payload {payload:?}"), e))?;

    let (mut out_file, mut guard) = create_temp_sibling(parent, 0o600)?;
    let mut buf = vec![0u8; STREAM_BUFFER_SIZE];

    loop {
        match stub_file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out_file
                .write_all(&buf[..n])
                .map_err(|e| CommonError::io("writing stub bytes to bundle", e))?,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(CommonError::io(format!("reading stub {stub:?}"), e)),
        }
    }

    let mut hasher = Sha256::new();
    let mut written_payload_size: u64 = 0;
    loop {
        match payload_file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out_file
                    .write_all(&buf[..n])
                    .map_err(|e| CommonError::io("writing payload bytes to bundle", e))?;
                hasher.update(&buf[..n]);
                written_payload_size = written_payload_size.saturating_add(n as u64);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(CommonError::io(format!("reading payload {payload:?}"), e)),
        }
    }

    if written_payload_size != expected_payload_len || written_payload_size == 0 {
        return Err(CommonError::InvalidTrailer(
            "payload size changed while creating installer bundle".into(),
        ));
    }

    let trailer = InstallerTrailer {
        payload_size: written_payload_size,
        sha256: hasher.finalize().into(),
        version: version.to_string(),
        magic: *CODENOVA_MAGIC,
    };
    let trailer_bytes = trailer.to_bytes()?;
    out_file
        .write_all(&trailer_bytes)
        .map_err(|e| CommonError::io("writing trailer bytes to bundle", e))?;
    out_file
        .sync_all()
        .map_err(|e| CommonError::io("syncing bundle temp file", e))?;
    #[cfg(unix)]
    out_file
        .set_permissions(fs::Permissions::from_mode(0o755))
        .map_err(|e| CommonError::io("setting executable mode on bundle", e))?;
    drop(out_file);

    replace_file_atomic(guard.path(), out)?;
    guard.defuse();
    sync_parent_dir_best_effort(parent);
    Ok(trailer)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use crate::crypto::sha256_bytes;

    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn round_trip_and_empty_stub() {
        let dir = TempDir::new().unwrap();
        let stub = dir.path().join("stub");
        let payload = dir.path().join("payload.tar.gz");
        let out = dir.path().join("setup.run");

        let stub_bytes = vec![0x7f; 123];
        let payload_bytes = b"fake-tar-gz-payload-bytes-0123456789".to_vec();
        fs::write(&stub, &stub_bytes).unwrap();
        fs::write(&payload, &payload_bytes).unwrap();

        let written = write_installer_bundle(&stub, &payload, "1.0.0", &out).unwrap();
        assert_eq!(written.payload_size, payload_bytes.len() as u64);
        assert_eq!(written.sha256, sha256_bytes(&payload_bytes));
        assert_eq!(written.version, "1.0.0");
        assert_eq!(&written.magic, CODENOVA_MAGIC);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o7777,
            0o755
        );

        let (read_trailer, stub_end) = read_and_verify_trailer(&out).unwrap();
        assert_eq!(stub_end, 123);
        assert_eq!(read_trailer, written);
        assert_eq!(read_trailer.sha256_hex(), written.sha256_hex());

        // Empty stub (stub_end == 0) is allowed.
        let empty_stub = dir.path().join("empty_stub");
        let out_empty_stub = dir.path().join("empty_stub.run");
        fs::write(&empty_stub, b"").unwrap();
        write_installer_bundle(&empty_stub, &payload, "1.0.0", &out_empty_stub).unwrap();
        let (_, empty_stub_end) = read_and_verify_trailer(&out_empty_stub).unwrap();
        assert_eq!(empty_stub_end, 0);
    }

    #[test]
    fn rejects_single_byte_corruption_in_payload_and_trailer() {
        let dir = TempDir::new().unwrap();
        let stub = dir.path().join("stub");
        let payload = dir.path().join("payload");
        let out = dir.path().join("bundle.run");
        fs::write(&stub, vec![0xAAu8; 64]).unwrap();
        fs::write(&payload, b"payload-data-for-corruption-tests-12345").unwrap();
        write_installer_bundle(&stub, &payload, "1.0.0", &out).unwrap();
        let original = fs::read(&out).unwrap();
        let stub_end = 64usize;
        let payload_len = 39usize;
        let trailer_start = stub_end + payload_len;

        // Payload flips: start, mid, end -> IntegrityMismatch.
        for pos in [stub_end, stub_end + payload_len / 2, trailer_start - 1] {
            let mut mutated = original.clone();
            mutated[pos] ^= 0x01;
            let p = dir.path().join(format!("p_{pos}.run"));
            fs::write(&p, mutated).unwrap();
            assert!(
                matches!(
                    read_and_verify_trailer(&p),
                    Err(CommonError::IntegrityMismatch(_))
                ),
                "payload flip at {pos} should fail IntegrityMismatch"
            );
        }

        // Trailer flips across payload_size (0), sha256 (8), version non-ASCII (40),
        // version trailing padding (55), and magic (56).
        // Note: per PROJECT.md §4, the embedded SHA-256 covers payload bytes only;
        // external SHA256SUMS.txt covers full-file integrity including printable version bytes.
        for (offset, mask) in [
            (0usize, 0x01u8),
            (8, 0x01),
            (40, 0x80),
            (55, 0x01),
            (56, 0x01),
        ] {
            let mut mutated = original.clone();
            mutated[trailer_start + offset] ^= mask;
            let p = dir.path().join(format!("t_{offset}.run"));
            fs::write(&p, mutated).unwrap();
            assert!(
                matches!(
                    read_and_verify_trailer(&p),
                    Err(CommonError::InvalidTrailer(_) | CommonError::IntegrityMismatch(_))
                ),
                "trailer flip at offset {offset} (mask {mask:#x}) should fail verification"
            );
        }
    }

    #[test]
    fn rejects_structural_and_bounds_attacks() {
        let dir = TempDir::new().unwrap();

        // Shorter than 64 bytes.
        let short = dir.path().join("short.run");
        fs::write(&short, vec![0u8; 63]).unwrap();
        assert!(matches!(
            read_and_verify_trailer(&short),
            Err(CommonError::InvalidTrailer(_))
        ));

        let make_raw = |payload_size: u64, ver: [u8; 16], magic: [u8; 8]| {
            let mut file_bytes = vec![0u8; 16];
            let mut t = [0u8; TRAILER_SIZE];
            t[0..8].copy_from_slice(&payload_size.to_le_bytes());
            t[40..56].copy_from_slice(&ver);
            t[56..64].copy_from_slice(&magic);
            file_bytes.extend_from_slice(&t);
            file_bytes
        };
        let mut ok_ver = [0u8; 16];
        ok_ver[..5].copy_from_slice(b"1.0.0");

        let mut bad_interior_ver = [0u8; 16];
        bad_interior_ver[..9].copy_from_slice(b"1.0.0\0BAD");

        let mut non_ascii_ver = [0u8; 16];
        non_ascii_ver[..4].copy_from_slice(b"1.\xff0");

        let cases = [
            ("bad magic", make_raw(8, ok_ver, *b"BADMAGIC")),
            ("zero payload", make_raw(0, ok_ver, *CODENOVA_MAGIC)),
            ("oversized payload", make_raw(17, ok_ver, *CODENOVA_MAGIC)),
            (
                "u64 max payload",
                make_raw(u64::MAX, ok_ver, *CODENOVA_MAGIC),
            ),
            ("empty version", make_raw(8, [0u8; 16], *CODENOVA_MAGIC)),
            (
                "non-ascii version",
                make_raw(8, non_ascii_ver, *CODENOVA_MAGIC),
            ),
            (
                "interior non-NUL garbage",
                make_raw(8, bad_interior_ver, *CODENOVA_MAGIC),
            ),
        ];
        for (name, bytes) in cases {
            let p = dir.path().join(format!("{}.run", name.replace(' ', "_")));
            fs::write(&p, bytes).unwrap();
            assert!(
                matches!(
                    read_and_verify_trailer(&p),
                    Err(CommonError::InvalidTrailer(_))
                ),
                "case {name:?} should fail InvalidTrailer"
            );
        }
    }

    #[test]
    fn write_bundle_argument_guards() {
        let dir = TempDir::new().unwrap();
        let stub = dir.path().join("stub");
        let empty = dir.path().join("empty");
        let payload = dir.path().join("payload");
        let out = dir.path().join("out.run");
        fs::write(&stub, b"s").unwrap();
        fs::write(&empty, b"").unwrap();
        fs::write(&payload, b"p").unwrap();

        assert!(matches!(
            write_installer_bundle(&stub, &empty, "1.0.0", &out),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "12345678901234567", &out),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "1.0 0", &out),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "1.0.0", &stub),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "1.0.0", &payload),
            Err(CommonError::InvalidArgument(_))
        ));
    }

    #[test]
    fn write_bundle_rejects_nonexistent_parent_dotdot_aliases_without_creating_dirs() {
        let dir = TempDir::new().unwrap();
        let stub = dir.path().join("stub");
        let payload = dir.path().join("payload");
        fs::write(&stub, b"ORIG_STUB").unwrap();
        fs::write(&payload, b"ORIG_PAYLOAD").unwrap();

        let alias_stub = dir.path().join("sub/../stub");
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "1.0.0", &alias_stub),
            Err(CommonError::InvalidArgument(_))
        ));
        assert_eq!(fs::read(&stub).unwrap(), b"ORIG_STUB");
        assert_eq!(fs::read(&payload).unwrap(), b"ORIG_PAYLOAD");
        assert!(!dir.path().join("sub").exists());

        let alias_payload = dir.path().join("sub/../payload");
        assert!(matches!(
            write_installer_bundle(&stub, &payload, "1.0.0", &alias_payload),
            Err(CommonError::InvalidArgument(_))
        ));
        assert_eq!(fs::read(&stub).unwrap(), b"ORIG_STUB");
        assert_eq!(fs::read(&payload).unwrap(), b"ORIG_PAYLOAD");
        assert!(!dir.path().join("sub").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let other = dir.path().join("other");
            fs::create_dir_all(&other).unwrap();
            let sym_dir = dir.path().join("sym_dir");
            symlink(dir.path(), &sym_dir).unwrap();
            let alias_sym_dir = other.join("missing/../../sym_dir/stub");
            assert!(matches!(
                write_installer_bundle(&stub, &payload, "1.0.0", &alias_sym_dir),
                Err(CommonError::InvalidArgument(_))
            ));
            assert_eq!(fs::read(&stub).unwrap(), b"ORIG_STUB");
            assert!(!other.join("missing").exists());

            let sym_to_stub = dir.path().join("sym_to_stub");
            symlink(&stub, &sym_to_stub).unwrap();
            let alias_sym_leaf = dir.path().join("sub/../sym_to_stub");
            assert!(matches!(
                write_installer_bundle(&stub, &payload, "1.0.0", &alias_sym_leaf),
                Err(CommonError::InvalidArgument(_))
            ));
            assert!(fs::symlink_metadata(&sym_to_stub)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(fs::read(&stub).unwrap(), b"ORIG_STUB");
            assert!(!dir.path().join("sub").exists());

            // Unrelated dangling symlink remains replaceable.
            let dangling = dir.path().join("dangling.run");
            symlink(dir.path().join("does_not_exist"), &dangling).unwrap();
            write_installer_bundle(&stub, &payload, "1.0.0", &dangling).unwrap();
            assert!(!fs::symlink_metadata(&dangling)
                .unwrap()
                .file_type()
                .is_symlink());
            assert!(read_and_verify_trailer(&dangling).is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_trailer_rejects_fifo_without_hanging() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = TempDir::new().unwrap();
        let fifo = dir.path().join("pipe.fifo");
        let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());

        let res = read_and_verify_trailer(&fifo);
        assert!(
            matches!(res, Err(CommonError::InvalidTrailer(_))),
            "expected InvalidTrailer for FIFO, got {res:?}"
        );
    }
}
