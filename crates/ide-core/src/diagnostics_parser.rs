use std::path::Path;

use codenova_common::fs_safe::strip_windows_verbatim;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub col: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_col: Option<u32>,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Parses GCC/Clang compiler diagnostics from stderr output.
///
/// Correctly preserves Windows drive letters (`C:\dir\main.cpp:12:5: error: ...`
/// and `C:/dir/main.cpp:12: warning: ...`) without splitting on the drive colon,
/// extracts optional `[-W...]` diagnostic codes, derives `end_col` from trailing
/// `^~~~` caret lines when present, and normalizes workspace-contained paths to
/// forward-slash relative paths.
pub fn parse_diagnostics(output: &str, workspace_root: Option<&Path>) -> Vec<Diagnostic> {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut last_idx: Option<usize> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed_start = line.trim_start();

        // Skip contextual inclusion headers and multiline code snippets.
        if trimmed_start.starts_with("In file included from ")
            || trimmed_start.starts_with("from ")
            || trimmed_start.starts_with("In function ")
            || trimmed_start.starts_with("At global scope:")
        {
            last_idx = None;
            continue;
        }

        // Parse caret highlight line (e.g. "      |      ^~~~~") to refine endCol on prior diagnostic.
        if let Some(idx) = last_idx {
            if let Some(end_col) = parse_caret_end_col(line) {
                let diag = &mut diagnostics[idx];
                if end_col > diag.col {
                    diag.end_col = Some(end_col);
                }
                last_idx = None;
                continue;
            }
            if is_source_snippet_line(line) {
                continue;
            }
        }

        if let Some(diag) = parse_standard_diagnostic(line, workspace_root)
            .or_else(|| parse_linker_diagnostic(line, workspace_root))
        {
            diagnostics.push(diag);
            last_idx = Some(diagnostics.len() - 1);
        } else {
            last_idx = None;
        }
    }

    diagnostics
}

fn is_source_snippet_line(line: &str) -> bool {
    if let Some((left, _right)) = line.split_once('|') {
        let l = left.trim();
        return l.is_empty() || l.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn parse_caret_end_col(line: &str) -> Option<u32> {
    let content = line.split_once('|').map(|(_, r)| r).unwrap_or(line);
    let caret_byte = content.find('^')?;
    // Ignore lines with non-whitespace/non-tilde noise after the caret indicator.
    let after = &content[caret_byte + 1..];
    let tilde_count = after.bytes().take_while(|&b| b == b'~').count();
    let rest_after = &after[tilde_count..];
    if !rest_after.bytes().all(|b| b == b' ' || b == b'\t') {
        return None;
    }
    let before = &content[..caret_byte];
    if !before.bytes().all(|b| b == b' ' || b == b'\t' || b == b'~') {
        return None;
    }
    // Skip leading single space GCC/Clang places after '|'.
    let leading_trim = if line.contains('|') && content.starts_with(' ') {
        1
    } else {
        0
    };
    let start_col = caret_byte.saturating_sub(leading_trim) + 1;
    let end_col = start_col + tilde_count;
    u32::try_from(end_col + 1).ok()
}

fn split_file_line_col(line: &str) -> Option<(&str, u32, Option<u32>, &str)> {
    let bytes = line.as_bytes();
    // Skip past Windows drive letter prefix like `C:\` or `C:/` so we never split on drive ':'.
    let search_start = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        3
    } else {
        0
    };

    let rel_colon = line[search_start..].find(':')?;
    let colon1 = search_start + rel_colon;
    let file = &line[..colon1];
    if file.is_empty() || file.eq_ignore_ascii_case("collect2") || file.eq_ignore_ascii_case("ld") {
        return None;
    }

    let after1 = &line[colon1 + 1..];
    let (line_num, after_line) = parse_leading_u32(after1)?;
    let after_line = after_line.strip_prefix(':')?;

    let (col_num, rest) = if let Some((c, after_col)) = parse_leading_u32(after_line) {
        if let Some(after_col_colon) = after_col.strip_prefix(':') {
            (Some(c), after_col_colon)
        } else {
            (None, after_line)
        }
    } else {
        (None, after_line)
    };

    Some((file, line_num, col_num, rest.trim_start()))
}

fn parse_leading_u32(s: &str) -> Option<(u32, &str)> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let val = s[..digits].parse::<u32>().ok()?;
    Some((val, &s[digits..]))
}

fn parse_standard_diagnostic(line: &str, workspace_root: Option<&Path>) -> Option<Diagnostic> {
    let (file, line_num, col_num, rest) = split_file_line_col(line)?;
    let (severity, msg_raw) = if let Some(m) = rest.strip_prefix("fatal error:") {
        ("error", m)
    } else if let Some(m) = rest.strip_prefix("error:") {
        ("error", m)
    } else if let Some(m) = rest.strip_prefix("warning:") {
        ("warning", m)
    } else {
        let m = rest.strip_prefix("note:")?;
        ("note", m)
    };

    let (message, code) = extract_diagnostic_code(msg_raw.trim());
    Some(Diagnostic {
        file: normalize_diagnostic_path(file, workspace_root),
        line: line_num.max(1),
        col: col_num.unwrap_or(1).max(1),
        end_col: None,
        severity: severity.to_string(),
        message,
        code,
    })
}

fn parse_linker_diagnostic(line: &str, workspace_root: Option<&Path>) -> Option<Diagnostic> {
    let (file, line_num, col_num, rest) = split_file_line_col(line)?;
    if rest.starts_with("undefined reference to")
        || rest.starts_with("multiple definition of")
        || rest.starts_with("relocation truncated")
    {
        return Some(Diagnostic {
            file: normalize_diagnostic_path(file, workspace_root),
            line: line_num.max(1),
            col: col_num.unwrap_or(1).max(1),
            end_col: None,
            severity: "error".to_string(),
            message: rest.to_string(),
            code: Some("linker".to_string()),
        });
    }
    None
}

fn extract_diagnostic_code(msg: &str) -> (String, Option<String>) {
    if msg.ends_with(']') {
        if let Some(open) = msg.rfind('[') {
            let candidate = &msg[open + 1..msg.len() - 1];
            let looks_like_code = candidate.starts_with("-W")
                || candidate.starts_with("clang-")
                || candidate.starts_with("cppcheck-")
                || candidate.starts_with("readability-")
                || candidate.starts_with("modernize-")
                || candidate.starts_with("bugprone-");
            if looks_like_code && !candidate.contains(' ') {
                return (
                    msg[..open].trim_end().to_string(),
                    Some(candidate.to_string()),
                );
            }
        }
    }
    (msg.to_string(), None)
}

fn normalize_diagnostic_path(raw: &str, workspace_root: Option<&Path>) -> String {
    let cleaned = strip_windows_verbatim(raw.trim()).replace('\\', "/");
    if let Some(root) = workspace_root {
        let root_str = strip_windows_verbatim(&root.to_string_lossy()).replace('\\', "/");
        let root_trimmed = root_str.trim_end_matches('/');
        if !root_trimmed.is_empty() {
            if let Some(rel) = strip_prefix_norm(&cleaned, root_trimmed) {
                let rel = rel.trim_start_matches('/');
                if !rel.is_empty() {
                    return rel.to_string();
                }
            }
        }
    }
    cleaned.strip_prefix("./").unwrap_or(&cleaned).to_string()
}

fn strip_prefix_norm<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let pb = path.as_bytes();
    let rb = root.as_bytes();
    if pb.len() < rb.len() {
        return None;
    }
    let matches_prefix = if cfg!(windows) || is_windows_drive_path(path) {
        pb[..rb.len()].eq_ignore_ascii_case(rb)
    } else {
        &pb[..rb.len()] == rb
    };
    if !matches_prefix {
        return None;
    }
    if pb.len() == rb.len() || pb[rb.len()] == b'/' {
        Some(&path[rb.len()..])
    } else {
        None
    }
}

fn is_windows_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_posix_gcc_and_clang_diagnostics_with_codes_and_caret() {
        let stderr = "\
src/main.cpp:12:5: error: 'foo' was not declared in this scope
   12 |     foo();
      |     ^~~
src/main.cpp:15:9: warning: unused variable 'bar' [-Wunused-variable]
   15 |     int bar = 1;
      |         ^~~
include/hdr.hpp:3:1: note: declared here
main.cpp:8: fatal error: missing.hpp: No such file or directory
";
        let diags = parse_diagnostics(stderr, None);
        assert_eq!(diags.len(), 4);

        assert_eq!(diags[0].file, "src/main.cpp");
        assert_eq!(diags[0].line, 12);
        assert_eq!(diags[0].col, 5);
        assert_eq!(diags[0].severity, "error");
        assert_eq!(diags[0].end_col, Some(8));
        assert!(diags[0].message.contains("'foo' was not declared"));
        assert_eq!(diags[0].code, None);

        assert_eq!(diags[1].severity, "warning");
        assert_eq!(diags[1].code.as_deref(), Some("-Wunused-variable"));
        assert_eq!(diags[1].message, "unused variable 'bar'");

        assert_eq!(diags[2].file, "include/hdr.hpp");
        assert_eq!(diags[2].severity, "note");

        assert_eq!(diags[3].file, "main.cpp");
        assert_eq!(diags[3].line, 8);
        assert_eq!(diags[3].col, 1);
        assert_eq!(diags[3].severity, "error");
    }

    #[test]
    fn parses_windows_drive_letter_diagnostics_without_splitting_drive_colon() {
        let stderr = "\
C:\\Users\\dev\\proj\\src\\main.cpp:12:5: error: expected ';' before 'return'
C:/Users/dev/proj/include/util.hpp:4:10: warning: conversion from 'double' to 'int' [-Wconversion]
d:\\ws\\only_line.cpp:7: fatal error: foo.h: No such file or directory
";
        let ws = Path::new("c:\\Users\\dev\\proj");
        let diags = parse_diagnostics(stderr, Some(ws));
        assert_eq!(diags.len(), 3);

        assert_eq!(diags[0].file, "src/main.cpp");
        assert_eq!(diags[0].line, 12);
        assert_eq!(diags[0].col, 5);
        assert_eq!(diags[0].severity, "error");

        assert_eq!(diags[1].file, "include/util.hpp");
        assert_eq!(diags[1].line, 4);
        assert_eq!(diags[1].col, 10);
        assert_eq!(diags[1].severity, "warning");
        assert_eq!(diags[1].code.as_deref(), Some("-Wconversion"));

        assert_eq!(diags[2].file, "d:/ws/only_line.cpp");
        assert_eq!(diags[2].line, 7);
        assert_eq!(diags[2].col, 1);
        assert_eq!(diags[2].severity, "error");
    }

    #[test]
    fn parses_unc_and_linker_diagnostics() {
        let stderr = "\
\\\\server\\share\\proj\\main.cpp:9:3: error: invalid cast
src/main.cpp:20: undefined reference to `missing_fn()'
";
        let diags = parse_diagnostics(stderr, None);
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].file, "//server/share/proj/main.cpp");
        assert_eq!(diags[0].line, 9);
        assert_eq!(diags[1].file, "src/main.cpp");
        assert_eq!(diags[1].line, 20);
        assert_eq!(diags[1].code.as_deref(), Some("linker"));
    }

    #[test]
    fn normalizes_workspace_root_prefix_safely_at_segment_boundary() {
        let ws = Path::new("/tmp/ws");
        let stderr = "\
/tmp/ws/src/main.cpp:1:1: warning: inside [-Wall]
/tmp/ws_other/foo.cpp:2:1: warning: outside
";
        let diags = parse_diagnostics(stderr, Some(ws));
        assert_eq!(diags[0].file, "src/main.cpp");
        assert_eq!(diags[1].file, "/tmp/ws_other/foo.cpp");
    }
}
