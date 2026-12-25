use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use codenova_common::crypto::sha256_hex;
use codenova_common::schemas::{InstallManifest, ManifestFile};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_codenova-uninstall");

#[test]
fn uninstaller_cli_version_help_missing_and_purge() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg_cfg");
    let prefix = tmp.path().join("prefix");
    let cfg_dir = xdg_cfg.join("codenova");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(cfg_dir.join("settings.json"), b"{\"theme\":\"dark\"}").unwrap();

    let r_ver = Command::new(BIN).arg("--version").output().unwrap();
    assert_eq!(r_ver.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&r_ver.stdout).contains("1.0.0"));

    let r_help = Command::new(BIN).arg("--help").output().unwrap();
    assert_eq!(r_help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&r_help.stdout).contains("--purge-config"));

    let r_bad = Command::new(BIN).arg("--nope").output().unwrap();
    assert_eq!(r_bad.status.code(), Some(2));

    let r_miss = Command::new(BIN)
        .args(["--prefix", tmp.path().join("absent").to_str().unwrap()])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg_cfg)
        .output()
        .unwrap();
    assert_eq!(r_miss.status.code(), Some(1));

    // Stage minimal installation with user note inside prefix.
    fs::create_dir_all(prefix.join("bin")).unwrap();
    fs::create_dir_all(prefix.join("share/codenova")).unwrap();
    let app_bytes = b"binary-bytes";
    fs::write(prefix.join("bin/codenova"), app_bytes).unwrap();
    let user_note = prefix.join("user_file.txt");
    fs::write(&user_note, b"keep").unwrap();

    let local_bin = home.join(".local/bin");
    fs::create_dir_all(&local_bin).unwrap();
    let bin_link = local_bin.join("codenova");
    std::os::unix::fs::symlink(prefix.join("bin/codenova"), &bin_link).unwrap();

    let apps_dir = home.join(".local/share/applications");
    fs::create_dir_all(&apps_dir).unwrap();
    let desktop = apps_dir.join("codenova.desktop");
    fs::write(&desktop, b"[Desktop Entry]\nName=CodeNova\n").unwrap();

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
        symlinks: vec![bin_link.to_string_lossy().into_owned()],
        desktop_files: vec![desktop.to_string_lossy().into_owned()],
        toolchain_detected: BTreeMap::new(),
    };
    fs::write(
        prefix.join("share/codenova/manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // First uninstall with --purge-config removes recorded files, symlink, desktop entry, and config.
    let r_un = Command::new(BIN)
        .args(["--prefix", prefix.to_str().unwrap(), "--purge-config"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg_cfg)
        .output()
        .unwrap();
    assert_eq!(
        r_un.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_un.stderr)
    );
    assert!(!prefix.join("bin/codenova").exists());
    assert!(!bin_link.exists());
    assert!(!desktop.exists());
    assert!(!cfg_dir.exists());
    assert_eq!(fs::read(&user_note).unwrap(), b"keep");

    // Ensure non-empty prefix itself was preserved.
    assert!(PathBuf::from(&prefix).is_dir());
}
