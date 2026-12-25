use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use codenova_common::archive::create_tar_gz;
use codenova_common::crypto::{hex_encode, sha256_file};
use codenova_common::trailer::{read_and_verify_trailer, write_installer_bundle};
use serde_json::Value;
use tempfile::TempDir;

fn build_test_bundle(tmp: &Path, version: &str, extra_file: Option<(&str, &[u8])>) -> PathBuf {
    let stub = PathBuf::from(env!("CARGO_BIN_EXE_codenova-setup"));
    let src = tmp.join(format!("payload_src_{version}"));
    fs::create_dir_all(src.join("bin")).unwrap();
    fs::create_dir_all(src.join("share/codenova/icons")).unwrap();
    fs::create_dir_all(src.join("share/codenova/templates/cpp-hello")).unwrap();

    let fake_app = format!("#!/bin/sh\necho \"CodeNova {version}\"\n");
    let app_path = src.join("bin/codenova");
    fs::write(&app_path, fake_app).unwrap();
    fs::set_permissions(&app_path, fs::Permissions::from_mode(0o755)).unwrap();

    let uninst_src = stub.parent().unwrap().join("codenova-uninstall");
    if uninst_src.is_file() {
        let uninst_dst = src.join("bin/codenova-uninstall");
        fs::copy(&uninst_src, &uninst_dst).unwrap();
        fs::set_permissions(&uninst_dst, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fs::write(
        src.join("share/codenova/icons/codenova.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg'></svg>\n",
    )
    .unwrap();
    fs::write(
        src.join("share/codenova/templates/cpp-hello/main.cpp"),
        b"int main(){return 0;}\n",
    )
    .unwrap();
    fs::write(
        src.join("share/codenova/codenova.desktop.in"),
        "[Desktop Entry]\nType=Application\nName=CodeNova\nComment=v@VERSION@\nExec=@EXEC@ %F\nTryExec=@EXEC@\nPath=@PREFIX@\nIcon=@ICON@\n",
    )
    .unwrap();
    if let Some((rel, bytes)) = extra_file {
        let dst = src.join(rel);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(dst, bytes).unwrap();
    }

    let payload_gz = tmp.join(format!("payload_{version}.tar.gz"));
    create_tar_gz(&src, &payload_gz).unwrap();

    let bundle = tmp.join(format!("codenova-{version}.run"));
    write_installer_bundle(&stub, &payload_gz, version, &bundle).unwrap();
    bundle
}

fn run_cmd(
    bin: &Path,
    args: &[&str],
    home: &Path,
    xdg_cfg: &Path,
    stdin_data: Option<&str>,
) -> std::process::Output {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg_cfg)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().unwrap();
    if let Some(data) = stdin_data {
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(data.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

#[test]
fn verify_dry_run_extract_only_and_invalid_args() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg_cfg");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();

    let bundle = build_test_bundle(tmp.path(), "1.0.0", None);
    let prefix = tmp.path().join("prefix");
    let extract_dir = tmp.path().join("extracted");

    let r_ver = run_cmd(&bundle, &["--version"], &home, &xdg_cfg, None);
    assert_eq!(r_ver.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&r_ver.stdout).contains("1.0.0"));

    let r_verify = run_cmd(&bundle, &["--verify"], &home, &xdg_cfg, None);
    assert_eq!(
        r_verify.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_verify.stderr)
    );
    assert!(!prefix.exists());

    let r_dry = run_cmd(
        &bundle,
        &["--dry-run", "--prefix", prefix.to_str().unwrap()],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(r_dry.status.code(), Some(0));
    assert!(!prefix.exists());

    let r_ext = run_cmd(
        &bundle,
        &["--extract-only", extract_dir.to_str().unwrap()],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(
        r_ext.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_ext.stderr)
    );
    assert!(extract_dir.join("bin/codenova").is_file());
    assert!(!home.join(".local/bin/codenova").exists());
    assert!(!home
        .join(".local/share/applications/codenova.desktop")
        .exists());

    for bad in [&["--bogus"][..], &["--prefix"][..], &["--extract-only"][..]] {
        let r_bad = run_cmd(&bundle, bad, &home, &xdg_cfg, None);
        assert_eq!(r_bad.status.code(), Some(2), "args={bad:?}");
    }
}

#[test]
fn tampered_bundle_exits_3_without_creating_prefix() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg_cfg");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();

    let bundle = build_test_bundle(tmp.path(), "1.0.0", None);
    let (_, stub_end) = read_and_verify_trailer(&bundle).unwrap();
    let original = fs::read(&bundle).unwrap();

    // Flip payload byte.
    let mut bad_payload = original.clone();
    bad_payload[stub_end as usize + 8] ^= 0xFF;
    let p_payload = tmp.path().join("bad_payload.run");
    fs::write(&p_payload, &bad_payload).unwrap();
    fs::set_permissions(&p_payload, fs::Permissions::from_mode(0o755)).unwrap();

    // Flip trailer magic.
    let mut bad_magic = original.clone();
    let last = bad_magic.len() - 1;
    bad_magic[last] ^= 0x01;
    let p_magic = tmp.path().join("bad_magic.run");
    fs::write(&p_magic, &bad_magic).unwrap();
    fs::set_permissions(&p_magic, fs::Permissions::from_mode(0o755)).unwrap();

    // Truncated bundle.
    let p_trunc = tmp.path().join("trunc.run");
    fs::write(&p_trunc, &original[..original.len() - 100]).unwrap();
    fs::set_permissions(&p_trunc, fs::Permissions::from_mode(0o755)).unwrap();

    let prefix = tmp.path().join("should_not_exist");
    for bad in [&p_payload, &p_magic, &p_trunc] {
        let rv = run_cmd(bad, &["--verify"], &home, &xdg_cfg, None);
        assert_eq!(rv.status.code(), Some(3), "verify {:?}", bad.file_name());
        let ri = run_cmd(
            bad,
            &[
                "--silent",
                "--no-launch",
                "--prefix",
                prefix.to_str().unwrap(),
            ],
            &home,
            &xdg_cfg,
            None,
        );
        assert_eq!(ri.status.code(), Some(3), "install {:?}", bad.file_name());
        assert!(
            !prefix.exists(),
            "{:?} must not create prefix",
            bad.file_name()
        );
    }
}

#[test]
fn silent_install_upgrade_cancel_unwritable_and_uninstall_purge() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg_cfg");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&xdg_cfg).unwrap();

    let bundle_v1 = build_test_bundle(
        tmp.path(),
        "1.0.0",
        Some(("share/codenova/old.txt", b"old")),
    );
    let bundle_v2 = build_test_bundle(
        tmp.path(),
        "1.0.1",
        Some(("share/codenova/new.txt", b"new")),
    );
    let prefix = tmp.path().join("install prefix");

    // Cancel via --cli with 'n' and EOF -> exit 5, no prefix.
    let r_n = run_cmd(
        &bundle_v1,
        &["--cli", "--prefix", prefix.to_str().unwrap()],
        &home,
        &xdg_cfg,
        Some("n\n"),
    );
    assert_eq!(r_n.status.code(), Some(5));
    assert!(!prefix.exists());

    let r_eof = run_cmd(
        &bundle_v1,
        &["--cli", "--prefix", prefix.to_str().unwrap()],
        &home,
        &xdg_cfg,
        Some(""),
    );
    assert_eq!(r_eof.status.code(), Some(5));
    assert!(!prefix.exists());

    // Unwritable prefix (parent is a regular file) -> exit 4.
    let blocker = tmp.path().join("blocker_file");
    fs::write(&blocker, b"not a dir").unwrap();
    let bad_prefix = blocker.join("sub");
    let r_enotdir = run_cmd(
        &bundle_v1,
        &[
            "--silent",
            "--no-launch",
            "--prefix",
            bad_prefix.to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(r_enotdir.status.code(), Some(4));

    // Uninstall missing -> exit 1.
    let r_miss = run_cmd(
        &bundle_v1,
        &[
            "--uninstall",
            "--prefix",
            tmp.path().join("missing").to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(r_miss.status.code(), Some(1));

    // Silent install v1 (prefix contains a space to test desktop quoting).
    let r_inst = run_cmd(
        &bundle_v1,
        &[
            "--silent",
            "--no-launch",
            "--prefix",
            prefix.to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(
        r_inst.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_inst.stderr)
    );

    let manifest_path = prefix.join("share/codenova/manifest.json");
    let manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["app"], "codenova");
    assert_eq!(manifest["version"], "1.0.0");
    assert_eq!(
        PathBuf::from(manifest["prefix"].as_str().unwrap()),
        fs::canonicalize(&prefix).unwrap()
    );
    for entry in manifest["files"].as_array().unwrap() {
        let rel = entry["path"].as_str().unwrap();
        let expected_sha = entry["sha256"].as_str().unwrap();
        let actual_sha = hex_encode(&sha256_file(&prefix.join(rel)).unwrap());
        assert_eq!(actual_sha, expected_sha, "sha mismatch for {rel}");
    }
    assert!(prefix.join("share/codenova/old.txt").is_file());
    assert!(home.join(".local/bin/codenova").is_symlink());
    let desktop_txt =
        fs::read_to_string(home.join(".local/share/applications/codenova.desktop")).unwrap();
    assert!(desktop_txt.contains("Exec=\""));

    // Create user config & unrelated file inside prefix; upgrade to v1.0.1.
    let cfg_dir = xdg_cfg.join("codenova");
    fs::create_dir_all(&cfg_dir).unwrap();
    let settings = cfg_dir.join("settings.json");
    fs::write(&settings, b"{\"theme\":\"light\"}").unwrap();
    let user_note = prefix.join("user_keep.txt");
    fs::write(&user_note, b"preserve").unwrap();

    let r_upg = run_cmd(
        &bundle_v2,
        &[
            "--silent",
            "--no-launch",
            "--prefix",
            prefix.to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(
        r_upg.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_upg.stderr)
    );
    assert!(
        !prefix.join("share/codenova/old.txt").exists(),
        "stale file should be pruned on upgrade"
    );
    assert!(prefix.join("share/codenova/new.txt").is_file());
    assert_eq!(fs::read(&settings).unwrap(), b"{\"theme\":\"light\"}");
    assert_eq!(fs::read(&user_note).unwrap(), b"preserve");

    // Uninstall preserves config and unrelated file.
    let r_un = run_cmd(
        &bundle_v2,
        &["--uninstall", "--prefix", prefix.to_str().unwrap()],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(
        r_un.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_un.stderr)
    );
    assert!(!prefix.join("bin/codenova").exists());
    assert!(!home.join(".local/bin/codenova").exists());
    assert!(!home
        .join(".local/share/applications/codenova.desktop")
        .exists());
    assert_eq!(fs::read(&settings).unwrap(), b"{\"theme\":\"light\"}");
    assert_eq!(fs::read(&user_note).unwrap(), b"preserve");

    // Reinstall + --uninstall --purge-config removes config dir.
    let r_re = run_cmd(
        &bundle_v2,
        &[
            "--silent",
            "--no-launch",
            "--no-desktop",
            "--no-bin-link",
            "--prefix",
            prefix.to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(r_re.status.code(), Some(0));
    assert!(!home.join(".local/bin/codenova").exists());
    assert!(!home
        .join(".local/share/applications/codenova.desktop")
        .exists());

    let r_purge = run_cmd(
        &bundle_v2,
        &[
            "--uninstall",
            "--purge-config",
            "--prefix",
            prefix.to_str().unwrap(),
        ],
        &home,
        &xdg_cfg,
        None,
    );
    assert_eq!(
        r_purge.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&r_purge.stderr)
    );
    assert!(!cfg_dir.exists());
}
