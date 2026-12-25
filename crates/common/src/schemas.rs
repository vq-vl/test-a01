use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{CommonError, Result};
use crate::fs_safe::{is_cross_platform_absolute_path, validate_relative_path};
use crate::version::{validate_version_str, CODENOVA_APP_ID};

const MAX_RECENT_WORKSPACES: usize = 100;

fn default_config_version() -> u32 {
    1
}

fn default_language() -> String {
    "cpp".to_string()
}

fn default_compiler() -> String {
    "auto".to_string()
}

fn default_std() -> String {
    "c++20".to_string()
}

fn default_flags() -> Vec<String> {
    vec!["-Wall".into(), "-Wextra".into(), "-g".into()]
}

fn default_include_dirs() -> Vec<String> {
    vec!["include".into()]
}

fn default_sources() -> Vec<String> {
    vec!["auto".into()]
}

/// Returns the default compiled C++ binary output path for the target OS.
pub fn default_cpp_output_path() -> &'static str {
    #[cfg(windows)]
    {
        ".codenova/build/app.exe"
    }
    #[cfg(not(windows))]
    {
        ".codenova/build/app"
    }
}

fn default_output() -> String {
    default_cpp_output_path().to_string()
}

fn default_cwd() -> String {
    ".".to_string()
}

fn default_theme() -> String {
    "dark".to_string()
}

fn default_font_size() -> u32 {
    14
}

fn default_tab_size() -> u32 {
    4
}

fn default_true() -> bool {
    true
}

fn err_validation(field: &str, message: impl Into<String>) -> CommonError {
    CommonError::Validation {
        field: field.to_string(),
        message: message.into(),
    }
}

fn validate_compiler_name(field: &str, compiler: &str) -> Result<()> {
    if compiler.is_empty() {
        return Err(err_validation(field, "must not be empty"));
    }
    if compiler.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) {
        return Err(err_validation(field, "contains NUL or control characters"));
    }
    if compiler.starts_with('-') {
        return Err(err_validation(field, "must not start with '-'"));
    }
    Ok(())
}

fn validate_std(field: &str, std_name: &str) -> Result<()> {
    let suffix = std_name
        .strip_prefix("gnu++")
        .or_else(|| std_name.strip_prefix("c++"))
        .or_else(|| std_name.strip_prefix("gnu"))
        .or_else(|| std_name.strip_prefix('c'))
        .ok_or_else(|| err_validation(field, "must start with c++, gnu++, c, or gnu"))?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(err_validation(
            field,
            "standard version suffix must be non-empty ASCII alphanumeric",
        ));
    }
    Ok(())
}

fn validate_flag_list(field: &str, flags: &[String]) -> Result<()> {
    for flag in flags {
        if flag.is_empty() || flag.bytes().any(|b| b == 0) {
            return Err(err_validation(
                field,
                "flags must be non-empty and must not contain NUL bytes",
            ));
        }
    }
    Ok(())
}

fn validate_abs_path_str(field: &str, value: &str) -> Result<()> {
    if !is_cross_platform_absolute_path(value) {
        return Err(err_validation(
            field,
            "must be a non-empty POSIX or Windows absolute path without NUL or control characters",
        ));
    }
    Ok(())
}

fn validate_optional_label(field: &str, value: &Option<String>) -> Result<()> {
    if let Some(label) = value {
        if label.is_empty() || label.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) {
            return Err(err_validation(
                field,
                "must be non-empty without NUL or control characters",
            ));
        }
    }
    Ok(())
}

/// Workspace configuration stored in `<workspace>/codenova.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CppProjectConfig {
    #[serde(default = "default_config_version")]
    pub version: u32,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_compiler")]
    pub compiler: String,
    #[serde(default = "default_std")]
    pub std: String,
    #[serde(default = "default_flags")]
    pub flags: Vec<String>,
    #[serde(default = "default_include_dirs")]
    pub include_dirs: Vec<String>,
    #[serde(default = "default_sources")]
    pub sources: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default = "default_output")]
    pub output: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_cwd")]
    pub cwd: String,
}

impl Default for CppProjectConfig {
    fn default() -> Self {
        Self {
            version: default_config_version(),
            language: default_language(),
            compiler: default_compiler(),
            std: default_std(),
            flags: default_flags(),
            include_dirs: default_include_dirs(),
            sources: default_sources(),
            links: Vec::new(),
            output: default_output(),
            args: Vec::new(),
            cwd: default_cwd(),
        }
    }
}

impl CppProjectConfig {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(err_validation("version", "must be 1"));
        }
        if !matches!(self.language.as_str(), "cpp" | "c") {
            return Err(err_validation("language", "must be 'cpp' or 'c'"));
        }
        validate_compiler_name("compiler", &self.compiler)?;
        validate_std("std", &self.std)?;
        validate_flag_list("flags", &self.flags)?;
        for dir in &self.include_dirs {
            validate_relative_path(dir)
                .map_err(|e| err_validation("includeDirs", e.to_string()))?;
        }
        for src in &self.sources {
            if src != "auto" {
                validate_relative_path(src)
                    .map_err(|e| err_validation("sources", e.to_string()))?;
            }
        }
        validate_flag_list("links", &self.links)?;
        let norm_out = validate_relative_path(&self.output)
            .map_err(|e| err_validation("output", e.to_string()))?;
        if norm_out == Path::new(".") {
            return Err(err_validation("output", "must not be '.'"));
        }
        for arg in &self.args {
            if arg.bytes().any(|b| b == 0) {
                return Err(err_validation("args", "must not contain NUL bytes"));
            }
        }
        validate_relative_path(&self.cwd).map_err(|e| err_validation("cwd", e.to_string()))?;
        Ok(())
    }
}

/// File entry recorded inside `<prefix>/share/codenova/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestFile {
    pub path: String,
    pub sha256: String,
    /// Octal mode string such as `"0755"` or `"0644"`.
    pub mode: String,
}

impl ManifestFile {
    pub fn validate(&self) -> Result<()> {
        let norm = validate_relative_path(&self.path)
            .map_err(|e| err_validation("files.path", e.to_string()))?;
        if norm == Path::new(".") {
            return Err(err_validation("files.path", "must not be '.'"));
        }
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err_validation(
                "files.sha256",
                "must be a 64-character hex string",
            ));
        }
        let m = self.mode.as_bytes();
        let valid_len = m.len() == 3 || m.len() == 4;
        let all_octal = m.iter().all(|&b| (b'0'..=b'7').contains(&b));
        let no_special_bits = m.len() == 3 || (m.len() == 4 && m[0] == b'0');
        if !valid_len || !all_octal || !no_special_bits {
            return Err(err_validation(
                "files.mode",
                "must be a 3- or 4-digit octal string without suid/sgid/sticky bits",
            ));
        }
        Ok(())
    }
}

/// Installation manifest written to `<prefix>/share/codenova/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallManifest {
    pub app: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundled_toolchain: Option<String>,
    pub prefix: String,
    pub installed_at: String,
    pub files: Vec<ManifestFile>,
    pub symlinks: Vec<String>,
    pub desktop_files: Vec<String>,
    pub toolchain_detected: BTreeMap<String, String>,
}

impl InstallManifest {
    pub fn validate(&self) -> Result<()> {
        if self.app != CODENOVA_APP_ID {
            return Err(err_validation(
                "app",
                format!("must equal {CODENOVA_APP_ID:?}"),
            ));
        }
        validate_version_str(&self.version)
            .map_err(|e| err_validation("version", e.to_string()))?;
        validate_optional_label("target", &self.target)?;
        validate_optional_label("bundledToolchain", &self.bundled_toolchain)?;
        validate_abs_path_str("prefix", &self.prefix)?;
        if self.installed_at.is_empty()
            || self
                .installed_at
                .bytes()
                .any(|b| b == 0 || b < 0x20 || b == 0x7F)
        {
            return Err(err_validation(
                "installedAt",
                "must be non-empty without NUL or control characters",
            ));
        }
        for file in &self.files {
            file.validate()?;
        }
        for link in &self.symlinks {
            validate_abs_path_str("symlinks", link)?;
        }
        for df in &self.desktop_files {
            validate_abs_path_str("desktopFiles", df)?;
        }
        for (key, val) in &self.toolchain_detected {
            if key.is_empty() || key.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) {
                return Err(err_validation(
                    "toolchainDetected",
                    "keys must be non-empty without NUL or control characters",
                ));
            }
            if val.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) {
                return Err(err_validation(
                    "toolchainDetected",
                    "values must not contain NUL or control characters",
                ));
            }
        }
        Ok(())
    }
}

/// User settings persisted in `<config-dir>/settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_font_size")]
    pub font_size: u32,
    #[serde(default = "default_tab_size")]
    pub tab_size: u32,
    #[serde(default)]
    pub word_wrap: bool,
    #[serde(default = "default_true")]
    pub minimap: bool,
    #[serde(default)]
    pub auto_save: bool,
    #[serde(default = "default_compiler")]
    pub compiler: String,
    #[serde(default = "default_std")]
    pub cpp_std: String,
    #[serde(default = "default_flags")]
    pub cpp_flags: Vec<String>,
    #[serde(default)]
    pub recent_workspaces: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            font_size: default_font_size(),
            tab_size: default_tab_size(),
            word_wrap: false,
            minimap: true,
            auto_save: false,
            compiler: default_compiler(),
            cpp_std: default_std(),
            cpp_flags: default_flags(),
            recent_workspaces: Vec::new(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        if !matches!(self.theme.as_str(), "dark" | "light") {
            return Err(err_validation("theme", "must be 'dark' or 'light'"));
        }
        if !(8..=72).contains(&self.font_size) {
            return Err(err_validation("fontSize", "must be between 8 and 72"));
        }
        if !(1..=16).contains(&self.tab_size) {
            return Err(err_validation("tabSize", "must be between 1 and 16"));
        }
        validate_compiler_name("compiler", &self.compiler)?;
        validate_std("cppStd", &self.cpp_std)?;
        validate_flag_list("cppFlags", &self.cpp_flags)?;
        if self.recent_workspaces.len() > MAX_RECENT_WORKSPACES {
            return Err(err_validation(
                "recentWorkspaces",
                format!("must not exceed {MAX_RECENT_WORKSPACES} entries"),
            ));
        }
        for ws in &self.recent_workspaces {
            if ws.is_empty() || ws.bytes().any(|b| b == 0) {
                return Err(err_validation(
                    "recentWorkspaces",
                    "entries must be non-empty without NUL bytes",
                ));
            }
        }
        Ok(())
    }
}

/// Detected C/C++ compiler metadata returned by `/api/doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompilerInfo {
    pub name: String,
    pub path: String,
    pub version: String,
    pub smoke_test_ok: bool,
}

/// Detected auxiliary toolchain entry returned by `/api/doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn cpp_project_config_defaults_and_exact_keys() {
        let cfg: CppProjectConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, CppProjectConfig::default());
        assert!(cfg.validate().is_ok());

        let v: Value = serde_json::to_value(&cfg).unwrap();
        let obj = v.as_object().unwrap();
        for key in [
            "version",
            "language",
            "compiler",
            "std",
            "flags",
            "includeDirs",
            "sources",
            "links",
            "output",
            "args",
            "cwd",
        ] {
            assert!(obj.contains_key(key), "missing JSON key {key}");
        }
        assert_eq!(obj["output"], default_cpp_output_path());
        assert_eq!(obj["std"], "c++20");

        let round_trip: CppProjectConfig = serde_json::from_value(v).unwrap();
        assert_eq!(round_trip, cfg);

        // Unknown fields are tolerated for forward compatibility.
        let with_extra: CppProjectConfig =
            serde_json::from_str(r#"{"futureField": 123, "std": "c++23"}"#).unwrap();
        assert_eq!(with_extra.std, "c++23");
        assert!(with_extra.validate().is_ok());
    }

    #[test]
    fn install_manifest_exact_keys_and_mode_string() {
        let mut tc = BTreeMap::new();
        tc.insert("g++".into(), "13.3.0".into());
        tc.insert("clangd".into(), "18.1.3".into());
        let manifest = InstallManifest {
            app: "codenova".into(),
            version: "1.0.0".into(),
            target: None,
            bundled_toolchain: None,
            prefix: "/home/user/.local/share/codenova".into(),
            installed_at: "2026-12-24T00:00:00Z".into(),
            files: vec![ManifestFile {
                path: "bin/codenova".into(),
                sha256: "a".repeat(64),
                mode: "0755".into(),
            }],
            symlinks: vec!["/home/user/.local/bin/codenova".into()],
            desktop_files: vec!["/home/user/.local/share/applications/codenova.desktop".into()],
            toolchain_detected: tc,
        };
        assert!(manifest.validate().is_ok());

        let v: Value = serde_json::to_value(&manifest).unwrap();
        for key in [
            "app",
            "version",
            "prefix",
            "installedAt",
            "files",
            "symlinks",
            "desktopFiles",
            "toolchainDetected",
        ] {
            assert!(v.get(key).is_some(), "missing manifest key {key}");
        }
        assert!(v.get("target").is_none());
        assert!(v.get("bundledToolchain").is_none());
        assert_eq!(v["files"][0]["mode"], Value::String("0755".into()));

        let round_trip: InstallManifest = serde_json::from_value(v).unwrap();
        assert_eq!(round_trip, manifest);

        // Windows manifest with w64devkit metadata validates cleanly on Linux too.
        let mut win_tc = BTreeMap::new();
        win_tc.insert("w64devkit".into(), "2.12.1".into());
        win_tc.insert("g++.exe".into(), "16.2.0".into());
        let win_manifest = InstallManifest {
            app: "codenova".into(),
            version: "1.0.0".into(),
            target: Some("x86_64-pc-windows-gnu".into()),
            bundled_toolchain: Some("w64devkit-2.12.1".into()),
            prefix: r"C:\Users\dev\AppData\Local\Programs\CodeNova".into(),
            installed_at: "2026-12-24T00:00:00Z".into(),
            files: vec![ManifestFile {
                path: "bin/codenova.exe".into(),
                sha256: "b".repeat(64),
                mode: "0755".into(),
            }],
            symlinks: vec![],
            desktop_files: vec![r"C:\Users\dev\Desktop\CodeNova.lnk".into()],
            toolchain_detected: win_tc,
        };
        assert!(win_manifest.validate().is_ok());
        let wv: Value = serde_json::to_value(&win_manifest).unwrap();
        assert_eq!(wv["target"], "x86_64-pc-windows-gnu");
        assert_eq!(wv["bundledToolchain"], "w64devkit-2.12.1");
        assert_eq!(wv["toolchainDetected"]["w64devkit"], "2.12.1");
    }

    #[test]
    fn settings_and_doctor_infos_exact_keys() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, Settings::default());
        assert!(settings.validate().is_ok());

        let sv: Value = serde_json::to_value(&settings).unwrap();
        for key in [
            "theme",
            "fontSize",
            "tabSize",
            "wordWrap",
            "minimap",
            "autoSave",
            "compiler",
            "cppStd",
            "cppFlags",
            "recentWorkspaces",
        ] {
            assert!(sv.get(key).is_some(), "missing settings key {key}");
        }

        let compiler = CompilerInfo {
            name: "g++".into(),
            path: "/usr/bin/g++".into(),
            version: "13.3.0".into(),
            smoke_test_ok: true,
        };
        let cv: Value = serde_json::to_value(&compiler).unwrap();
        assert_eq!(cv["smokeTestOk"], Value::Bool(true));

        let tool = ToolInfo {
            name: "clangd".into(),
            available: false,
            path: None,
            version: None,
        };
        let tv: Value = serde_json::to_value(&tool).unwrap();
        assert_eq!(tv["path"], Value::Null);
        assert_eq!(tv["version"], Value::Null);
    }

    #[test]
    fn validation_rejects_invalid_configs() {
        let mut cfg = CppProjectConfig {
            version: 2,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            output: "../evil".into(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            include_dirs: vec!["/etc".into()],
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            sources: vec!["a\\b".into()],
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            std: "bad;std".into(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            std: "c++".into(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());

        cfg = CppProjectConfig {
            args: vec!["".into(), "ok".into()], // empty string arg is legal in argv
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());

        let base_manifest = InstallManifest {
            app: "codenova".into(),
            version: "1.0.0".into(),
            target: None,
            bundled_toolchain: None,
            prefix: "/opt/codenova".into(),
            installed_at: "2026-12-24T00:00:00Z".into(),
            files: vec![ManifestFile {
                path: "bin/codenova".into(),
                sha256: "0".repeat(64),
                mode: "0755".into(),
            }],
            symlinks: vec![],
            desktop_files: vec![],
            toolchain_detected: BTreeMap::new(),
        };

        let mut m = base_manifest.clone();
        m.prefix = "relative/prefix".into();
        assert!(m.validate().is_err());

        m = base_manifest.clone();
        m.target = Some("".into());
        assert!(m.validate().is_err());

        m = base_manifest.clone();
        m.bundled_toolchain = Some("w64\0bad".into());
        assert!(m.validate().is_err());

        m = base_manifest.clone();
        m.files[0].sha256 = "xyz".into();
        assert!(m.validate().is_err());

        m = base_manifest.clone();
        m.files[0].mode = "4755".into();
        assert!(m.validate().is_err());

        m = base_manifest;
        m.files[0].path = "../x".into();
        assert!(m.validate().is_err());

        let mut st = Settings {
            font_size: 2,
            ..Default::default()
        };
        assert!(st.validate().is_err());

        st = Settings {
            theme: "neon".into(),
            ..Default::default()
        };
        assert!(st.validate().is_err());

        st = Settings {
            recent_workspaces: (0..101).map(|i| format!("/ws/{i}")).collect(),
            ..Default::default()
        };
        assert!(st.validate().is_err());

        // Regression tests: empty mode, multibyte verbatim paths, device namespace, control chars.
        let empty_mode = ManifestFile {
            path: "bin/a".into(),
            sha256: "0".repeat(64),
            mode: "".into(),
        };
        assert!(matches!(
            empty_mode.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_prefix = base_manifest_for_regressions();
        bad_prefix.prefix = r"\\?\aệ".into();
        assert!(matches!(
            bad_prefix.validate(),
            Err(CommonError::Validation { .. })
        ));

        bad_prefix.prefix = r"\\.\pipe\foo".into();
        assert!(matches!(
            bad_prefix.validate(),
            Err(CommonError::Validation { .. })
        ));

        let bad_cfg = CppProjectConfig {
            output: "//?/aệ".into(),
            ..Default::default()
        };
        // "//?/aệ" is rejected as UNC/double-slash without panicking.
        assert!(matches!(
            bad_cfg.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_tc_nl = base_manifest_for_regressions();
        bad_tc_nl
            .toolchain_detected
            .insert("g++".into(), "13.3\n0".into());
        assert!(matches!(
            bad_tc_nl.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_tc_nul = base_manifest_for_regressions();
        bad_tc_nul
            .toolchain_detected
            .insert("g++".into(), "13.3\0".into());
        assert!(matches!(
            bad_tc_nul.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_tc_empty_key = base_manifest_for_regressions();
        bad_tc_empty_key
            .toolchain_detected
            .insert("".into(), "13.3.0".into());
        assert!(matches!(
            bad_tc_empty_key.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_tc_key_nl = base_manifest_for_regressions();
        bad_tc_key_nl
            .toolchain_detected
            .insert("g++\n".into(), "13.3.0".into());
        assert!(matches!(
            bad_tc_key_nl.validate(),
            Err(CommonError::Validation { .. })
        ));

        let mut bad_tc_key_nul = base_manifest_for_regressions();
        bad_tc_key_nul
            .toolchain_detected
            .insert("g++\0".into(), "13.3.0".into());
        assert!(matches!(
            bad_tc_key_nul.validate(),
            Err(CommonError::Validation { .. })
        ));

        // BUG-2 regressions: malformed verbatim/UNC paths rejected across prefix, symlinks, desktop_files.
        for malformed in [
            r"\\?\/foo",
            "//?//etc/passwd",
            r"\\?\/",
            r"\\?\//server/share",
            r"\\?\\\server\share",
            r"\\?\UNC\server\ ",
            r"\\?\UNC\ \share",
            // RES-1: padded '.'/'..'/'?' UNC components.
            r"\\?\UNC\ . \share",
            r"\\?\UNC\ ? \share",
            r"\\ . \share",
            r"\\?\UNC\..\share",
            r"\\?\UNC\server\.",
            r"\\?\UNC\server\..",
            r"\\?\UNC\server\?",
            r"\\server\.",
            r"\\server\..",
            // RES-2: ASCII control characters.
            "/opt/codenova\n",
            "/opt/codenova\x1b[31m",
            "C:\\foo\r\n",
            "\\\\?\\UNC\\server\\\x01",
            "\\\\?\\UNC\\server\\\t",
            // RES-3: mixed verbatim UNC separators and '..' components.
            r"\\?\unc/server/share",
            r"\\?\UNC/server/share",
            r"\\?\UNC\server/share",
            "//?/UNC\\server\\share",
            r"\\?\UNC\server\share\..\escape",
        ] {
            let mut m_prefix = base_manifest_for_regressions();
            m_prefix.prefix = malformed.into();
            assert!(
                matches!(m_prefix.validate(), Err(CommonError::Validation { .. })),
                "expected Validation error for prefix {malformed:?}"
            );

            let mut m_link = base_manifest_for_regressions();
            m_link.symlinks = vec![malformed.into()];
            assert!(
                matches!(m_link.validate(), Err(CommonError::Validation { .. })),
                "expected Validation error for symlinks {malformed:?}"
            );

            let mut m_df = base_manifest_for_regressions();
            m_df.desktop_files = vec![malformed.into()];
            assert!(
                matches!(m_df.validate(), Err(CommonError::Validation { .. })),
                "expected Validation error for desktop_files {malformed:?}"
            );
        }

        // LOW-3 regressions: ASCII control chars rejected in relative config/manifest paths.
        let bad_out_ctrl = CppProjectConfig {
            output: "build/app\n".into(),
            ..Default::default()
        };
        assert!(matches!(
            bad_out_ctrl.validate(),
            Err(CommonError::Validation { .. })
        ));

        let bad_file_ctrl = ManifestFile {
            path: "bin/app\x1b[31m".into(),
            sha256: "0".repeat(64),
            mode: "0755".into(),
        };
        assert!(matches!(
            bad_file_ctrl.validate(),
            Err(CommonError::Validation { .. })
        ));
    }

    fn base_manifest_for_regressions() -> InstallManifest {
        InstallManifest {
            app: "codenova".into(),
            version: "1.0.0".into(),
            target: None,
            bundled_toolchain: None,
            prefix: "/opt/codenova".into(),
            installed_at: "2026-12-24T00:00:00Z".into(),
            files: vec![ManifestFile {
                path: "bin/codenova".into(),
                sha256: "0".repeat(64),
                mode: "0755".into(),
            }],
            symlinks: vec![],
            desktop_files: vec![],
            toolchain_detected: BTreeMap::new(),
        }
    }
}
