use crate::error::{CommonError, Result};

pub const CODENOVA_NAME: &str = "CodeNova";
pub const CODENOVA_APP_ID: &str = "codenova";
pub const CODENOVA_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CODENOVA_MAGIC: &[u8; 8] = b"CNVAINS1";
pub const TRAILER_SIZE: usize = 64;
pub const TRAILER_VERSION_LEN: usize = 16;

/// Validates an installer/manifest version string for the 16-byte ASCII trailer field.
pub(crate) fn validate_version_str(version: &str) -> Result<()> {
    if version.is_empty() {
        return Err(CommonError::InvalidArgument(
            "version must not be empty".into(),
        ));
    }
    if version.len() > TRAILER_VERSION_LEN {
        return Err(CommonError::InvalidArgument(format!(
            "version exceeds {TRAILER_VERSION_LEN} bytes"
        )));
    }
    if !version.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CommonError::InvalidArgument(
            "version must contain only printable ASCII non-whitespace characters".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_contract() {
        assert_eq!(CODENOVA_NAME, "CodeNova");
        assert_eq!(CODENOVA_APP_ID, "codenova");
        assert_eq!(CODENOVA_VERSION, "1.0.0");
        assert!(CODENOVA_VERSION.len() <= TRAILER_VERSION_LEN);
        assert!(CODENOVA_VERSION.bytes().all(|b| b.is_ascii_graphic()));
        assert_eq!(CODENOVA_MAGIC, b"CNVAINS1");
        assert_eq!(CODENOVA_MAGIC.len(), 8);
        assert_eq!(TRAILER_SIZE, 64);
    }

    #[test]
    fn validate_version_rejects_invalid_values() {
        assert!(validate_version_str("1.0.0").is_ok());
        assert!(validate_version_str("1234567890123456").is_ok());
        assert!(validate_version_str("").is_err());
        assert!(validate_version_str("12345678901234567").is_err());
        assert!(validate_version_str("1.0 0").is_err());
        assert!(validate_version_str("1.0\n0").is_err());
        assert!(validate_version_str("1.0\u{00e9}").is_err());
    }
}
