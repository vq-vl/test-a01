use std::fs::File;
use std::hint::black_box;
use std::io::{ErrorKind, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{CommonError, Result};

pub const STREAM_BUFFER_SIZE: usize = 64 * 1024;
const MAX_RANDOM_TOKEN_BYTES: usize = 1_048_576;
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256_bytes(data))
}

pub fn sha256_reader<R: Read>(mut reader: R) -> Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUFFER_SIZE];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(CommonError::io("reading stream for sha256", e)),
        }
    }
    Ok(hasher.finalize().into())
}

/// Streams SHA-256 over a regular file (passing a FIFO/socket may block).
pub fn sha256_file(path: &Path) -> Result<[u8; 32]> {
    let file =
        File::open(path).map_err(|e| CommonError::io(format!("opening {path:?} for sha256"), e))?;
    sha256_reader(file)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX_LOWER[(b >> 4) as usize]);
        out.push(HEX_LOWER[(b & 0x0f) as usize]);
    }
    String::from_utf8(out).expect("hex digits are valid ASCII")
}

/// Generates `num_bytes` of OS CSPRNG entropy encoded as `2 * num_bytes` lowercase hex chars.
pub fn random_token_hex(num_bytes: usize) -> Result<String> {
    if num_bytes == 0 {
        return Err(CommonError::InvalidArgument(
            "num_bytes must be greater than 0".into(),
        ));
    }
    if num_bytes > MAX_RANDOM_TOKEN_BYTES {
        return Err(CommonError::InvalidArgument(format!(
            "num_bytes exceeds maximum of {MAX_RANDOM_TOKEN_BYTES}"
        )));
    }
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|e| CommonError::Crypto(format!("CSPRNG failure: {e}")))?;
    Ok(hex_encode(&buf))
}

/// Constant-time byte-slice comparison with no early return on length mismatch.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_diff = a.len() ^ b.len();
    let mut diff = ((len_diff | len_diff.wrapping_neg()) >> (usize::BITS - 1)) as u8;
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let x = if i < a.len() { black_box(a[i]) } else { 0 };
        let y = if i < b.len() { black_box(b[i]) } else { 0 };
        diff |= black_box(x ^ y);
    }
    black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io::Write;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn sha256_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn sha256_file_one_million_a_streaming() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("million_a.txt");
        let mut f = File::create(&path).unwrap();
        let chunk = vec![b'a'; 10_000];
        for _ in 0..100 {
            f.write_all(&chunk).unwrap();
        }
        drop(f);

        let digest = sha256_file(&path).unwrap();
        assert_eq!(
            hex_encode(&digest),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_file_errors_on_missing_and_dir() {
        let dir = TempDir::new().unwrap();
        assert!(matches!(
            sha256_file(&dir.path().join("nonexistent")),
            Err(CommonError::Io { .. })
        ));
        assert!(matches!(
            sha256_file(dir.path()),
            Err(CommonError::Io { .. })
        ));
    }

    #[test]
    fn random_token_hex_properties() {
        let err_zero = random_token_hex(0).unwrap_err();
        assert_eq!(err_zero.code(), "INVALID_ARGUMENT");

        let err_huge = random_token_hex(MAX_RANDOM_TOKEN_BYTES + 1).unwrap_err();
        assert_eq!(err_huge.code(), "INVALID_ARGUMENT");

        let t16 = random_token_hex(16).unwrap();
        assert_eq!(t16.len(), 32);
        assert!(t16
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));

        let mut seen = HashSet::new();
        for _ in 0..64 {
            let tok = random_token_hex(32).unwrap();
            assert_eq!(tok.len(), 64);
            assert!(tok
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            assert!(seen.insert(tok), "duplicate CSPRNG token generated");
        }
    }

    #[test]
    fn constant_time_eq_cases() {
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(!constant_time_eq(b"a", b""));
        assert!(constant_time_eq(b"codenova-token", b"codenova-token"));
        assert!(!constant_time_eq(b"codenova-token", b"dodenova-token"));
        assert!(!constant_time_eq(b"codenova-token", b"codenova-tokeo"));
        assert!(!constant_time_eq(b"a", b"a\0"));
        assert!(!constant_time_eq(b"a\0", b"a"));
        assert!(!constant_time_eq(b"short", b"much-longer-slice"));
    }
}
