use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use codenova_common::process::{run_command, ProcessOptions};
use codenova_common::schemas::{CompilerInfo, ToolInfo};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::error::{IdeError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInfo {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub compilers: Vec<CompilerInfo>,
    pub tools: BTreeMap<String, ToolInfo>,
    pub browsers: Vec<BrowserInfo>,
    pub status: String,
}

pub fn exe_name(stem: &str) -> String {
    #[cfg(windows)]
    {
        if stem.to_ascii_lowercase().ends_with(".exe") {
            stem.to_string()
        } else {
            format!("{stem}.exe")
        }
    }
    #[cfg(not(windows))]
    {
        stem.to_string()
    }
}

/// Returns candidate bundled `w64devkit/bin` directories in Windows-first priority order
/// relative to the running `codenova` executable.
pub fn bundled_toolchain_dirs() -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let Some(exe_dir) = exe.parent() else {
        return Vec::new();
    };
    let candidates = [
        exe_dir.join("w64devkit").join("bin"),
        exe_dir.join("..").join("w64devkit").join("bin"),
        exe_dir.join("resources").join("w64devkit").join("bin"),
    ];
    let mut dirs = Vec::new();
    for cand in candidates {
        if cand.is_dir() {
            let norm = fs::canonicalize(&cand).unwrap_or(cand);
            if !dirs.contains(&norm) {
                dirs.push(norm);
            }
        }
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Searches explicit priority directories first (bundled `w64devkit/bin`), then `PATH`.
pub fn find_tool_path_with_priority(
    candidates: &[&str],
    priority_dirs: &[PathBuf],
) -> Option<PathBuf> {
    for dir in priority_dirs {
        for cand in candidates {
            let full = dir.join(exe_name(cand));
            if is_executable_file(&full) {
                return Some(full);
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for cand in candidates {
                let full = dir.join(exe_name(cand));
                if is_executable_file(&full) {
                    return Some(full);
                }
            }
        }
    }
    None
}

pub const CLANGD_CANDIDATES: &[&str] = &[
    "clangd",
    "clangd-20",
    "clangd-19",
    "clangd-18",
    "clangd-17",
    "clangd-16",
];
pub const GDB_CANDIDATES: &[&str] = &["gdb"];
pub const CLANG_FORMAT_CANDIDATES: &[&str] = &[
    "clang-format",
    "clang-format-20",
    "clang-format-19",
    "clang-format-18",
    "clang-format-17",
    "clang-format-16",
];
pub const CLANG_TIDY_CANDIDATES: &[&str] = &[
    "clang-tidy",
    "clang-tidy-20",
    "clang-tidy-19",
    "clang-tidy-18",
    "clang-tidy-17",
    "clang-tidy-16",
];
pub const CPPCHECK_CANDIDATES: &[&str] = &["cppcheck"];

pub fn find_tool_path(candidates: &[&str]) -> Option<PathBuf> {
    let bundled = bundled_toolchain_dirs();
    find_tool_path_with_priority(candidates, &bundled)
}

/// Finds all distinct paths for a single tool stem, keeping bundled `w64devkit/bin` entries first.
fn find_all_tool_paths(stem: &str, priority_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        let already = found.iter().any(|existing| {
            #[cfg(windows)]
            {
                existing
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&p.to_string_lossy())
            }
            #[cfg(not(windows))]
            {
                existing == &p
            }
        });
        if !already {
            found.push(p);
        }
    };

    for dir in priority_dirs {
        let full = dir.join(exe_name(stem));
        if is_executable_file(&full) {
            push_unique(full);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let full = dir.join(exe_name(stem));
            if is_executable_file(&full) {
                push_unique(full);
            }
        }
    }
    found
}

pub fn detect_version(path: &Path) -> Option<String> {
    let argv = vec![path.to_string_lossy().into_owned(), "--version".to_string()];
    let opts = ProcessOptions {
        timeout: Some(Duration::from_secs(5)),
        max_output_bytes: Some(64 * 1024),
        ..Default::default()
    };
    let out = run_command(&argv, &opts).ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if let Some(line) = stdout.lines().map(str::trim).find(|l| !l.is_empty()) {
        return Some(line.to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

pub fn smoke_test_compiler(compiler_path: &Path, is_c: bool) -> bool {
    let Ok(tmp) = TempDir::new() else {
        return false;
    };
    let src_name = if is_c { "smoke.c" } else { "smoke.cpp" };
    let src_path = tmp.path().join(src_name);
    let bin_path = tmp.path().join(exe_name("smoke"));
    let code = if is_c {
        "#include <stdio.h>\nint main(void) { puts(\"CNVA_SMOKE_OK\"); return 0; }\n"
    } else {
        "#include <iostream>\nint main() { std::cout << \"CNVA_SMOKE_OK\\n\"; return 0; }\n"
    };
    if fs::write(&src_path, code).is_err() {
        return false;
    }

    let std_flag = if is_c { "-std=c17" } else { "-std=c++20" };
    let compile_argv = vec![
        compiler_path.to_string_lossy().into_owned(),
        std_flag.to_string(),
        src_path.to_string_lossy().into_owned(),
        "-o".to_string(),
        bin_path.to_string_lossy().into_owned(),
    ];
    let opts = ProcessOptions {
        cwd: Some(tmp.path().to_path_buf()),
        timeout: Some(Duration::from_secs(10)),
        max_output_bytes: Some(256 * 1024),
        ..Default::default()
    };
    let Ok(compile_out) = run_command(&compile_argv, &opts) else {
        return false;
    };
    if compile_out.timed_out || compile_out.exit_code != Some(0) || !bin_path.is_file() {
        return false;
    }

    let run_argv = vec![bin_path.to_string_lossy().into_owned()];
    let Ok(run_out) = run_command(&run_argv, &opts) else {
        return false;
    };
    !run_out.timed_out
        && run_out.exit_code == Some(0)
        && String::from_utf8_lossy(&run_out.stdout).contains("CNVA_SMOKE_OK")
}

pub fn resolve_compiler(preference: &str, language: &str) -> Result<PathBuf> {
    let pref = preference.trim();
    if pref.is_empty() || pref.eq_ignore_ascii_case("auto") {
        let candidates: &[&str] = if language == "c" {
            &["gcc", "clang", "g++", "clang++"]
        } else {
            &["g++", "clang++"]
        };
        return find_tool_path(candidates).ok_or_else(|| {
            IdeError::not_found(
                "MISSING_COMPILER",
                "no C/C++ compiler found (checked bundled w64devkit and PATH)",
            )
        });
    }

    if pref.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F) || pref.starts_with('-') {
        return Err(IdeError::bad_request(
            "INVALID_COMPILER",
            "invalid compiler executable name",
        ));
    }

    if pref.contains('/') || pref.contains('\\') {
        let p = PathBuf::from(pref);
        if is_executable_file(&p) {
            return Ok(p);
        }
        return Err(IdeError::not_found(
            "MISSING_COMPILER",
            format!("compiler not found or not executable: {pref}"),
        ));
    }

    find_tool_path(&[pref]).ok_or_else(|| {
        IdeError::not_found(
            "MISSING_COMPILER",
            format!("compiler not found in bundled toolchain or PATH: {pref}"),
        )
    })
}

pub fn detect_browsers() -> Vec<BrowserInfo> {
    let mut found = Vec::new();
    let mut push_unique = |name: &str, path: PathBuf| {
        let path_str = path.to_string_lossy().into_owned();
        let exists = found.iter().any(|b: &BrowserInfo| {
            #[cfg(windows)]
            {
                b.path.eq_ignore_ascii_case(&path_str)
            }
            #[cfg(not(windows))]
            {
                b.path == path_str
            }
        });
        if !exists {
            found.push(BrowserInfo {
                name: name.to_string(),
                path: path_str,
            });
        }
    };

    #[cfg(windows)]
    {
        let specs = [
            (
                "Microsoft Edge",
                "msedge.exe",
                r"Microsoft\Edge\Application\msedge.exe",
            ),
            (
                "Google Chrome",
                "chrome.exe",
                r"Google\Chrome\Application\chrome.exe",
            ),
            (
                "Brave",
                "brave.exe",
                r"BraveSoftware\Brave-Browser\Application\brave.exe",
            ),
        ];
        for (name, exe, rel) in specs {
            if let Some(hit) = find_tool_path_with_priority(&[exe], &[]) {
                push_unique(name, hit);
            }
            for env_key in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
                if let Some(root) = std::env::var_os(env_key) {
                    if !root.is_empty() {
                        let cand = PathBuf::from(root).join(rel);
                        if cand.is_file() {
                            push_unique(name, cand);
                        }
                    }
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        let specs = [
            ("Google Chrome", "google-chrome"),
            ("Chromium", "chromium"),
            ("Chromium", "chromium-browser"),
            ("Brave", "brave-browser"),
            ("Microsoft Edge", "microsoft-edge"),
        ];
        for (name, bin) in specs {
            if let Some(hit) = find_tool_path_with_priority(&[bin], &[]) {
                push_unique(name, hit);
            }
        }
    }

    found
}

pub fn doctor_report() -> DoctorReport {
    let bundled = bundled_toolchain_dirs();
    let mut compilers = Vec::new();
    for (stem, is_c) in [("g++", false), ("clang++", false), ("gcc", true)] {
        for path in find_all_tool_paths(stem, &bundled) {
            let version = detect_version(&path).unwrap_or_else(|| "unknown".to_string());
            let smoke_test_ok = smoke_test_compiler(&path, is_c);
            compilers.push(CompilerInfo {
                name: exe_name(stem),
                path: path.to_string_lossy().into_owned(),
                version,
                smoke_test_ok,
            });
        }
    }

    let tool_specs: &[(&str, &[&str])] = &[
        ("clangd", CLANGD_CANDIDATES),
        ("gdb", GDB_CANDIDATES),
        ("clangFormat", CLANG_FORMAT_CANDIDATES),
        ("clangTidy", CLANG_TIDY_CANDIDATES),
        ("cppcheck", CPPCHECK_CANDIDATES),
        ("cmake", &["cmake"]),
        ("make", &["make", "mingw32-make"]),
        ("ninja", &["ninja"]),
    ];

    let mut tools = BTreeMap::new();
    for (json_key, candidates) in tool_specs {
        let info = match find_tool_path_with_priority(candidates, &bundled) {
            Some(path) => ToolInfo {
                name: candidates[0].to_string(),
                available: true,
                version: detect_version(&path),
                path: Some(path.to_string_lossy().into_owned()),
            },
            None => ToolInfo {
                name: candidates[0].to_string(),
                available: false,
                path: None,
                version: None,
            },
        };
        tools.insert((*json_key).to_string(), info);
    }

    let browsers = detect_browsers();
    let status = if compilers.iter().any(|c| c.smoke_test_ok) {
        "ok"
    } else {
        "missing_compiler"
    }
    .to_string();

    DoctorReport {
        compilers,
        tools,
        browsers,
        status,
    }
}

pub fn format_doctor_text(report: &DoctorReport) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "CodeNova Toolchain Doctor — status: {}",
        report.status
    ));
    lines.push(String::new());
    lines.push("Compilers:".to_string());
    if report.compilers.is_empty() {
        lines.push("  (none detected)".to_string());
    } else {
        for c in &report.compilers {
            let smoke = if c.smoke_test_ok { "PASS" } else { "FAIL" };
            lines.push(format!(
                "  - {} ({}) [smoke: {}]\n      {}",
                c.name, c.version, smoke, c.path
            ));
        }
    }
    lines.push(String::new());
    lines.push("Tools:".to_string());
    for (key, info) in &report.tools {
        if info.available {
            lines.push(format!(
                "  - {key}: {} ({})",
                info.path.as_deref().unwrap_or("?"),
                info.version.as_deref().unwrap_or("unknown")
            ));
        } else {
            lines.push(format!("  - {key}: not found"));
        }
    }
    lines.push(String::new());
    lines.push("Browsers:".to_string());
    if report.browsers.is_empty() {
        lines.push("  (none detected)".to_string());
    } else {
        for b in &report.browsers {
            lines.push(format!("  - {}: {}", b.name, b.path));
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_priority_overrides_path() {
        let tmp = TempDir::new().unwrap();
        let bundled = tmp.path().join("w64devkit/bin");
        fs::create_dir_all(&bundled).unwrap();
        let fake_gpp = bundled.join(exe_name("g++"));
        fs::write(&fake_gpp, "#!/bin/sh\necho bundled\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_gpp, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let picked = find_tool_path_with_priority(&["g++"], &[bundled]).unwrap();
        assert_eq!(picked, fake_gpp);
    }

    #[test]
    fn real_doctor_report_and_smoke_test() {
        let report = doctor_report();
        assert_eq!(
            report.status, "ok",
            "expected working C++ compiler: {report:?}"
        );
        assert!(report.compilers.iter().any(|c| c.smoke_test_ok));
        for key in [
            "clangd",
            "gdb",
            "clangFormat",
            "clangTidy",
            "cppcheck",
            "cmake",
            "make",
            "ninja",
        ] {
            assert!(report.tools.contains_key(key), "missing tools.{key}");
        }
        let text = format_doctor_text(&report);
        assert!(text.contains("CodeNova Toolchain Doctor"));
    }

    #[test]
    fn resolve_compiler_rejects_flag_injection() {
        assert_eq!(
            resolve_compiler("--version", "cpp")
                .unwrap_err()
                .http_status(),
            400
        );
    }
}
