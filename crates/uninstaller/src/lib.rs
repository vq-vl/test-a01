use std::collections::BTreeSet;
use std::env;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use codenova_common::fs_safe::resolve_contained_path;
use codenova_common::schemas::InstallManifest;

#[derive(Debug)]
pub struct UninstallError {
    pub exit_code: u8,
    pub message: String,
}

impl UninstallError {
    pub fn new(exit_code: u8, message: impl Into<String>) -> Self {
        Self {
            exit_code,
            message: message.into(),
        }
    }
}

impl fmt::Display for UninstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UninstallError {}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct UninstallReport {
    pub files_removed: usize,
    pub symlinks_removed: usize,
    pub desktop_files_removed: usize,
    pub dirs_removed: usize,
    pub config_purged: bool,
}

/// Resolves the user's CodeNova config directory (`$XDG_CONFIG_HOME/codenova` or `~/.config/codenova`).
pub fn resolve_config_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return Some(p.join("codenova"));
            }
        }
    }
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .map(|h| h.join(".config").join("codenova"))
}

/// Resolves the default Linux install prefix (`$HOME/.local/share/codenova`).
pub fn default_install_prefix() -> Option<PathBuf> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .map(|h| h.join(".local").join("share").join("codenova"))
}

fn manifest_path(prefix: &Path) -> PathBuf {
    prefix.join("share").join("codenova").join("manifest.json")
}

fn is_safe_symlink_to_prefix(link_path: &Path, canon_prefix: &Path) -> bool {
    if !link_path.is_absolute() {
        return false;
    }
    let meta = match fs::symlink_metadata(link_path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    if link_path.file_name().and_then(|n| n.to_str()) != Some("codenova") {
        return false;
    }
    let Ok(target) = fs::read_link(link_path) else {
        return false;
    };
    let resolved_target = if target.is_absolute() {
        target
    } else {
        link_path.parent().unwrap_or(Path::new("/")).join(target)
    };
    if resolved_target.starts_with(canon_prefix) {
        return true;
    }
    fs::canonicalize(&resolved_target)
        .map(|c| c.starts_with(canon_prefix))
        .unwrap_or(false)
}

fn is_safe_desktop_entry(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name != "codenova.desktop" && !name.starts_with("codenova.") {
        return false;
    }
    let mut allowed_roots = Vec::new();
    if let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty()) {
        allowed_roots.push(PathBuf::from(home));
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            allowed_roots.push(p);
        }
    }
    if allowed_roots.is_empty() {
        return false;
    }
    let Ok(canon_parent) = path
        .parent()
        .ok_or(())
        .and_then(|p| fs::canonicalize(p).map_err(|_| ()))
    else {
        return false;
    };
    allowed_roots.iter().any(|root| {
        fs::canonicalize(root)
            .map(|canon_root| canon_parent.starts_with(&canon_root))
            .unwrap_or_else(|_| canon_parent.starts_with(root))
    })
}

fn remove_file_if_present(path: &Path) -> Result<bool, UninstallError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                return Err(UninstallError::new(
                    4,
                    format!("refusing to remove directory as file: {}", path.display()),
                ));
            }
            match fs::remove_file(path) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                Err(e) => Err(UninstallError::new(
                    4,
                    format!("failed to remove {}: {e}", path.display()),
                )),
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(UninstallError::new(
            4,
            format!("failed to inspect {}: {e}", path.display()),
        )),
    }
}

/// Uninstalls only the files, symlinks, and desktop entries recorded in
/// `<prefix>/share/codenova/manifest.json`, preserving unrelated user files and
/// preserving user config unless `purge_config` is explicitly `true`.
pub fn uninstall_prefix(
    prefix: &Path,
    purge_config: bool,
) -> Result<UninstallReport, UninstallError> {
    let mpath = manifest_path(prefix);
    if !mpath.is_file() {
        return Err(UninstallError::new(
            1,
            format!(
                "no CodeNova installation found at {} (missing {})",
                prefix.display(),
                mpath.display()
            ),
        ));
    }

    let canon_prefix = fs::canonicalize(prefix).map_err(|e| {
        UninstallError::new(
            1,
            format!("failed to resolve prefix {}: {e}", prefix.display()),
        )
    })?;

    let raw = fs::read_to_string(&mpath).map_err(|e| {
        UninstallError::new(
            1,
            format!("failed to read manifest {}: {e}", mpath.display()),
        )
    })?;
    let manifest: InstallManifest = serde_json::from_str(&raw).map_err(|e| {
        UninstallError::new(
            1,
            format!("invalid manifest JSON in {}: {e}", mpath.display()),
        )
    })?;
    manifest.validate().map_err(|e| {
        UninstallError::new(
            1,
            format!("manifest validation failed for {}: {e}", mpath.display()),
        )
    })?;

    let mut report = UninstallReport::default();
    let mut candidate_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    // 1. Remove recorded symlinks strictly pointing into this prefix.
    for sym in &manifest.symlinks {
        let link_path = PathBuf::from(sym);
        if is_safe_symlink_to_prefix(&link_path, &canon_prefix)
            && remove_file_if_present(&link_path)?
        {
            report.symlinks_removed += 1;
        }
    }

    // 2. Remove recorded desktop files (only regular non-symlink files inside HOME/XDG_DATA_HOME).
    for df in &manifest.desktop_files {
        let df_path = PathBuf::from(df);
        if is_safe_desktop_entry(&df_path) {
            if let Ok(meta) = fs::symlink_metadata(&df_path) {
                if meta.file_type().is_file() && remove_file_if_present(&df_path)? {
                    report.desktop_files_removed += 1;
                }
            }
        }
    }

    // 3. Remove only manifest-recorded files contained within `canon_prefix`.
    for entry in &manifest.files {
        let resolved = resolve_contained_path(&canon_prefix, &entry.path).map_err(|e| {
            UninstallError::new(
                1,
                format!(
                    "manifest file entry {:?} rejected (outside prefix): {e}",
                    entry.path
                ),
            )
        })?;
        if resolved == canon_prefix {
            return Err(UninstallError::new(
                1,
                "manifest file entry must not target the prefix root",
            ));
        }

        let mut parent = resolved.parent();
        while let Some(dir) = parent {
            if !dir.starts_with(&canon_prefix) {
                break;
            }
            candidate_dirs.insert(dir.to_path_buf());
            if dir == canon_prefix {
                break;
            }
            parent = dir.parent();
        }

        if remove_file_if_present(&resolved)? {
            report.files_removed += 1;
        }
    }

    // 4. Remove manifest.json itself and queue its parent dirs for empty-dir cleanup.
    let canon_manifest = canon_prefix
        .join("share")
        .join("codenova")
        .join("manifest.json");
    if let Some(dir) = canon_manifest.parent() {
        candidate_dirs.insert(dir.to_path_buf());
        if let Some(share_dir) = dir.parent() {
            candidate_dirs.insert(share_dir.to_path_buf());
        }
    }
    candidate_dirs.insert(canon_prefix.join("bin"));
    candidate_dirs.insert(canon_prefix.clone());
    let _ = remove_file_if_present(&canon_manifest)?;

    // 5. Remove empty directories deepest-first (never deletes non-empty user dirs).
    let mut dirs_sorted: Vec<PathBuf> = candidate_dirs.into_iter().collect();
    dirs_sorted.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs_sorted {
        if !dir.starts_with(&canon_prefix) {
            continue;
        }
        match fs::remove_dir(&dir) {
            Ok(()) => report.dirs_removed += 1,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty) => {}
            Err(_) => {}
        }
    }

    // 6. Purge config dir ONLY when explicitly requested.
    if purge_config {
        if let Some(cfg_dir) = resolve_config_dir() {
            if cfg_dir.file_name().and_then(|n| n.to_str()) == Some("codenova")
                && cfg_dir.parent().is_some()
            {
                match fs::remove_dir_all(&cfg_dir) {
                    Ok(()) => report.config_purged = true,
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(UninstallError::new(
                            4,
                            format!("failed to purge config dir {}: {e}", cfg_dir.display()),
                        ));
                    }
                }
            }
        }
    }

    Ok(report)
}

/// Writes an interactive confirmation prompt and returns `true` only for `y`/`yes`.
pub fn confirm_uninstall(prefix: &Path, purge_config: bool) -> bool {
    let extra = if purge_config {
        " and user configuration directory"
    } else {
        " (user configuration will be preserved)"
    };
    print!(
        "Uninstall CodeNova from {}{extra}? [y/N]: ",
        prefix.display()
    );
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => false,
        Ok(_) => matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use codenova_common::crypto::sha256_hex;
    use codenova_common::schemas::ManifestFile;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn uninstall_removes_manifest_files_and_preserves_user_files() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path().join("prefix");
        let bin_dir = prefix.join("bin");
        let share_dir = prefix.join("share/codenova");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&share_dir).unwrap();

        let app_bytes = b"fake binary";
        fs::write(bin_dir.join("codenova"), app_bytes).unwrap();
        let user_file = prefix.join("my_notes.txt");
        fs::write(&user_file, b"keep me").unwrap();

        #[cfg(unix)]
        let link_path = {
            let local_bin = tmp.path().join("local/bin");
            fs::create_dir_all(&local_bin).unwrap();
            let lp = local_bin.join("codenova");
            std::os::unix::fs::symlink(bin_dir.join("codenova"), &lp).unwrap();
            lp
        };

        let manifest = InstallManifest {
            app: "codenova".into(),
            version: "1.0.0".into(),
            target: Some("x86_64-unknown-linux-gnu".into()),
            bundled_toolchain: None,
            prefix: fs::canonicalize(&prefix)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            installed_at: "2026-12-25T00:00:00Z".into(),
            files: vec![ManifestFile {
                path: "bin/codenova".into(),
                sha256: sha256_hex(app_bytes),
                mode: "0755".into(),
            }],
            #[cfg(unix)]
            symlinks: vec![link_path.to_string_lossy().into_owned()],
            #[cfg(not(unix))]
            symlinks: vec![],
            desktop_files: vec![],
            toolchain_detected: BTreeMap::new(),
        };
        fs::write(
            share_dir.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let report = uninstall_prefix(&prefix, false).unwrap();
        assert_eq!(report.files_removed, 1);
        #[cfg(unix)]
        assert_eq!(report.symlinks_removed, 1);
        assert!(!bin_dir.join("codenova").exists());
        assert!(!share_dir.join("manifest.json").exists());
        #[cfg(unix)]
        assert!(!link_path.exists());
        assert_eq!(fs::read(&user_file).unwrap(), b"keep me");
    }

    #[test]
    fn uninstall_missing_prefix_returns_exit_code_1() {
        let tmp = TempDir::new().unwrap();
        let err = uninstall_prefix(&tmp.path().join("does_not_exist"), false).unwrap_err();
        assert_eq!(err.exit_code, 1);
    }

    #[test]
    fn uninstall_rejects_tampered_manifest_traversal() {
        let tmp = TempDir::new().unwrap();
        let prefix = tmp.path().join("prefix");
        let share_dir = prefix.join("share/codenova");
        fs::create_dir_all(&share_dir).unwrap();
        let victim = tmp.path().join("victim.txt");
        fs::write(&victim, b"do not delete").unwrap();

        let bad_manifest = serde_json::json!({
            "app": "codenova",
            "version": "1.0.0",
            "prefix": fs::canonicalize(&prefix).unwrap().to_string_lossy(),
            "installedAt": "2026-12-25T00:00:00Z",
            "files": [{"path": "../victim.txt", "sha256": "0".repeat(64), "mode": "0644"}],
            "symlinks": [],
            "desktopFiles": [],
            "toolchainDetected": {}
        });
        fs::write(
            share_dir.join("manifest.json"),
            serde_json::to_vec(&bad_manifest).unwrap(),
        )
        .unwrap();

        let err = uninstall_prefix(&prefix, false).unwrap_err();
        assert_eq!(err.exit_code, 1);
        assert_eq!(fs::read(&victim).unwrap(), b"do not delete");
    }
}
