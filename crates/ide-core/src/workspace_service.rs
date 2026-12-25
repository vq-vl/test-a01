use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::UNIX_EPOCH;

use codenova_common::fs_safe::{
    atomic_write_file, ensure_dir, is_probably_binary, resolve_contained_path,
    strip_windows_verbatim,
};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::{IdeError, Result};

const MAX_READ_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 16;
const MAX_TREE_ENTRIES: usize = 5_000;
const MAX_SEARCH_RESULTS_LIMIT: usize = 2_000;
const MAX_PREVIEW_CHARS: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub size: u64,
    pub mtime: u64,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReadResponse {
    pub path: String,
    pub content: String,
    pub encoding: String,
    pub size: u64,
    pub mtime: u64,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWriteResponse {
    pub ok: bool,
    pub mtime: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub path: String,
    pub line: usize,
    pub col: usize,
    pub preview: String,
}

#[derive(Clone)]
pub struct WorkspaceService {
    root: Arc<RwLock<PathBuf>>,
    write_lock: Arc<Mutex<()>>,
}

impl WorkspaceService {
    pub fn new(initial_root: PathBuf) -> Result<Self> {
        let canon = canonicalize_workspace_dir(&initial_root)?;
        Ok(Self {
            root: Arc::new(RwLock::new(canon)),
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn root(&self) -> PathBuf {
        self.root.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn root_string(&self) -> String {
        strip_windows_verbatim(&self.root().to_string_lossy()).into_owned()
    }

    pub fn workspace_name(&self) -> String {
        let root = self.root();
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.root_string())
    }

    pub fn has_config(&self) -> bool {
        self.root().join("codenova.json").is_file()
    }

    pub fn open(&self, path: &Path) -> Result<PathBuf> {
        let canon = canonicalize_workspace_dir(path)?;
        *self.root.write().unwrap_or_else(|e| e.into_inner()) = canon.clone();
        Ok(canon)
    }

    pub fn tree(&self, rel: &str, depth: usize) -> Result<TreeNode> {
        let root = self.root();
        let target = resolve_contained_path(&root, rel)?;
        let meta = fs::symlink_metadata(&target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                IdeError::not_found("NOT_FOUND", format!("path not found: {rel}"))
            } else {
                IdeError::internal("FS_ERROR", e.to_string())
            }
        })?;
        let bounded_depth = depth.min(MAX_TREE_DEPTH);
        let mut count = 0usize;
        let norm_rel = relative_slash_path(&root, &target);
        let name = if norm_rel == "." {
            self.workspace_name()
        } else {
            target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| norm_rel.clone())
        };
        build_tree_node(
            &root,
            &target,
            name,
            norm_rel,
            &meta,
            bounded_depth,
            &mut count,
        )
    }

    pub fn read_file(&self, rel: &str) -> Result<FileReadResponse> {
        let root = self.root();
        let target = resolve_contained_path(&root, rel)?;
        let meta = fs::metadata(&target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                IdeError::not_found("NOT_FOUND", format!("file not found: {rel}"))
            } else {
                IdeError::internal("FS_ERROR", e.to_string())
            }
        })?;
        if !meta.is_file() {
            return Err(IdeError::bad_request(
                "NOT_A_FILE",
                format!("path is not a regular file: {rel}"),
            ));
        }
        if meta.len() > MAX_READ_BYTES {
            return Err(IdeError::bad_request(
                "FILE_TOO_LARGE",
                format!("file exceeds {MAX_READ_BYTES} bytes limit"),
            ));
        }
        let bytes = fs::read(&target).map_err(|e| IdeError::internal("FS_READ", e.to_string()))?;
        if is_probably_binary(&bytes) {
            return Err(IdeError::bad_request(
                "BINARY_FILE",
                "binary files cannot be opened as UTF-8 text",
            ));
        }
        let content = String::from_utf8(bytes)
            .map_err(|_| IdeError::bad_request("BINARY_FILE", "file is not valid UTF-8"))?;
        let norm_rel = relative_slash_path(&root, &target);
        Ok(FileReadResponse {
            language: detect_language(&norm_rel).to_string(),
            path: norm_rel,
            content,
            encoding: "utf-8".to_string(),
            size: meta.len(),
            mtime: metadata_mtime_ms(&meta),
        })
    }

    pub fn write_file(
        &self,
        rel: &str,
        content: &str,
        expected_mtime: Option<u64>,
    ) -> Result<FileWriteResponse> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let root = self.root();
        let target = resolve_contained_path(&root, rel)?;
        if target == root {
            return Err(IdeError::bad_request(
                "INVALID_TARGET",
                "cannot write directly to workspace root",
            ));
        }

        match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.is_dir() {
                    return Err(IdeError::bad_request(
                        "IS_DIRECTORY",
                        format!("path is a directory: {rel}"),
                    ));
                }
                if let Some(expected) = expected_mtime {
                    let current = metadata_mtime_ms(&meta);
                    if current != expected {
                        return Err(IdeError::conflict(
                            "MTIME_CONFLICT",
                            format!(
                                "file modified externally (expected mtime {expected}, current {current})"
                            ),
                        ));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if expected_mtime.is_some() {
                    return Err(IdeError::conflict(
                        "MTIME_CONFLICT",
                        "file was deleted or moved externally",
                    ));
                }
            }
            Err(e) => return Err(IdeError::internal("FS_ERROR", e.to_string())),
        }

        let bytes = content.as_bytes();
        atomic_write_file(&target, bytes, None)?;
        let meta =
            fs::metadata(&target).map_err(|e| IdeError::internal("FS_STAT", e.to_string()))?;
        Ok(FileWriteResponse {
            ok: true,
            mtime: metadata_mtime_ms(&meta),
            size: meta.len(),
        })
    }

    pub fn create(&self, rel: &str, kind: &str, content: Option<&str>) -> Result<String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let root = self.root();
        let target = resolve_contained_path(&root, rel)?;
        if target == root {
            return Err(IdeError::bad_request(
                "INVALID_TARGET",
                "cannot create workspace root",
            ));
        }
        if fs::symlink_metadata(&target).is_ok() {
            return Err(IdeError::conflict(
                "ALREADY_EXISTS",
                format!("path already exists: {rel}"),
            ));
        }
        match kind {
            "dir" => ensure_dir(&target)?,
            "file" => atomic_write_file(&target, content.unwrap_or("").as_bytes(), None)?,
            _ => {
                return Err(IdeError::bad_request(
                    "INVALID_TYPE",
                    "type must be 'file' or 'dir'",
                ));
            }
        }
        Ok(relative_slash_path(&root, &target))
    }

    pub fn rename(&self, from_rel: &str, to_rel: &str) -> Result<String> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let root = self.root();
        let from_path = resolve_contained_path(&root, from_rel)?;
        let to_path = resolve_contained_path(&root, to_rel)?;
        if from_path == root || to_path == root {
            return Err(IdeError::bad_request(
                "INVALID_TARGET",
                "cannot rename workspace root",
            ));
        }
        let from_meta = fs::symlink_metadata(&from_path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                IdeError::not_found("NOT_FOUND", format!("source not found: {from_rel}"))
            } else {
                IdeError::internal("FS_ERROR", e.to_string())
            }
        })?;
        if from_path == to_path {
            return Ok(relative_slash_path(&root, &to_path));
        }
        if fs::symlink_metadata(&to_path).is_ok() {
            return Err(IdeError::conflict(
                "ALREADY_EXISTS",
                format!("destination already exists: {to_rel}"),
            ));
        }
        if from_meta.is_dir() && to_path.starts_with(&from_path) {
            return Err(IdeError::bad_request(
                "INVALID_TARGET",
                "cannot move a directory into itself",
            ));
        }
        if let Some(parent) = to_path.parent() {
            ensure_dir(parent)?;
        }
        fs::rename(&from_path, &to_path)
            .map_err(|e| IdeError::internal("FS_RENAME", e.to_string()))?;
        Ok(relative_slash_path(&root, &to_path))
    }

    pub fn delete(&self, rel: &str) -> Result<()> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let root = self.root();
        let target = resolve_contained_path(&root, rel)?;
        if target == root {
            return Err(IdeError::bad_request(
                "CANNOT_DELETE_ROOT",
                "cannot delete workspace root directory",
            ));
        }
        let meta = fs::symlink_metadata(&target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                IdeError::not_found("NOT_FOUND", format!("path not found: {rel}"))
            } else {
                IdeError::internal("FS_ERROR", e.to_string())
            }
        })?;
        if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir_all(&target)
                .map_err(|e| IdeError::internal("FS_DELETE", e.to_string()))?;
        } else {
            fs::remove_file(&target).map_err(|e| IdeError::internal("FS_DELETE", e.to_string()))?;
        }
        Ok(())
    }

    pub fn search(
        &self,
        query: &str,
        case_sensitive: bool,
        use_regex: bool,
        max_results: usize,
    ) -> Result<Vec<SearchMatch>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = max_results.clamp(1, MAX_SEARCH_RESULTS_LIMIT);
        let pattern = if use_regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .size_limit(1 << 20)
            .build()
            .map_err(|e| IdeError::bad_request("INVALID_REGEX", e.to_string()))?;

        let root = self.root();
        let mut matches = Vec::new();
        let walker = WalkDir::new(&root).follow_links(false).into_iter();
        for entry_res in walker.filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            if name == ".git" {
                return false;
            }
            if name == "build"
                && e.path()
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|p| p == ".codenova")
            {
                return false;
            }
            true
        }) {
            let Ok(entry) = entry_res else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() > MAX_SEARCH_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            if is_probably_binary(&bytes) {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let rel = relative_slash_path(&root, entry.path());
            for (idx, line) in text.lines().enumerate() {
                let line_clean = line.trim_end_matches('\r');
                if let Some(m) = re.find(line_clean) {
                    let col = line_clean[..m.start()].chars().count() + 1;
                    let preview = truncate_chars(line_clean, MAX_PREVIEW_CHARS);
                    matches.push(SearchMatch {
                        path: rel.clone(),
                        line: idx + 1,
                        col,
                        preview,
                    });
                    if matches.len() >= limit {
                        return Ok(matches);
                    }
                }
            }
        }

        matches.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
        Ok(matches)
    }
}

pub fn canonicalize_workspace_dir(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(IdeError::bad_request(
            "INVALID_WORKSPACE",
            "workspace path must not be empty",
        ));
    }
    let canon = fs::canonicalize(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            IdeError::not_found(
                "WORKSPACE_NOT_FOUND",
                format!("workspace not found: {}", path.display()),
            )
        } else {
            IdeError::bad_request(
                "INVALID_WORKSPACE",
                format!("cannot open workspace {}: {e}", path.display()),
            )
        }
    })?;
    if !canon.is_dir() {
        return Err(IdeError::bad_request(
            "INVALID_WORKSPACE",
            format!("workspace path is not a directory: {}", path.display()),
        ));
    }
    #[cfg(windows)]
    {
        if let Some(s) = canon.to_str() {
            return Ok(PathBuf::from(strip_windows_verbatim(s).into_owned()));
        }
    }
    Ok(canon)
}

pub fn metadata_mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn relative_slash_path(root: &Path, full: &Path) -> String {
    let rel = match full.strip_prefix(root) {
        Ok(r) => r,
        Err(_) => {
            #[cfg(windows)]
            {
                let r_str = strip_windows_verbatim(&root.to_string_lossy()).replace('\\', "/");
                let f_str = strip_windows_verbatim(&full.to_string_lossy()).replace('\\', "/");
                let r_trim = r_str.trim_end_matches('/');
                if f_str.len() >= r_trim.len()
                    && f_str.as_bytes()[..r_trim.len()].eq_ignore_ascii_case(r_trim.as_bytes())
                {
                    let tail = f_str[r_trim.len()..].trim_start_matches('/');
                    return if tail.is_empty() {
                        ".".to_string()
                    } else {
                        tail.to_string()
                    };
                }
            }
            return strip_windows_verbatim(&full.to_string_lossy()).replace('\\', "/");
        }
    };
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        ".".to_string()
    } else {
        s
    }
}

pub fn detect_language(path: &str) -> &'static str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let lower_name = file_name.to_ascii_lowercase();
    if lower_name == "cmakelists.txt" {
        return "cmake";
    }
    if lower_name == "makefile" || lower_name == "gnumakefile" {
        return "makefile";
    }
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" | "tpp" => "cpp",
        "c" | "h" => "c",
        "py" | "pyw" => "python",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" | "tsx" => "typescript",
        "json" => "json",
        "md" | "markdown" => "markdown",
        "rs" => "rust",
        "html" | "htm" => "html",
        "css" => "css",
        "sh" | "bash" | "zsh" => "shell",
        "cmake" => "cmake",
        "mk" => "makefile",
        "xml" | "svg" => "xml",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "ini" | "cfg" => "ini",
        "sql" => "sql",
        _ => "plaintext",
    }
}

fn build_tree_node(
    root: &Path,
    path: &Path,
    name: String,
    rel: String,
    meta: &fs::Metadata,
    remaining_depth: usize,
    count: &mut usize,
) -> Result<TreeNode> {
    let is_dir = meta.file_type().is_dir() && !meta.file_type().is_symlink();
    let mut children = Vec::new();
    if is_dir && remaining_depth > 0 && *count < MAX_TREE_ENTRIES {
        let mut entries: Vec<(String, PathBuf, fs::Metadata, bool)> = Vec::new();
        if let Ok(rd) = fs::read_dir(path) {
            for item in rd.flatten() {
                let entry_name = item.file_name().to_string_lossy().into_owned();
                if entry_name == ".git" {
                    continue;
                }
                let entry_path = item.path();
                let Ok(entry_meta) = fs::symlink_metadata(&entry_path) else {
                    continue;
                };
                if entry_meta.file_type().is_symlink() {
                    continue;
                }
                let entry_is_dir = entry_meta.file_type().is_dir();
                entries.push((entry_name, entry_path, entry_meta, entry_is_dir));
            }
        }
        entries.sort_by(|a, b| match (a.3, b.3) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => {
                a.0.to_ascii_lowercase()
                    .cmp(&b.0.to_ascii_lowercase())
                    .then_with(|| a.0.cmp(&b.0))
            }
        });
        for (entry_name, entry_path, entry_meta, _) in entries {
            if *count >= MAX_TREE_ENTRIES {
                break;
            }
            *count += 1;
            let entry_rel = relative_slash_path(root, &entry_path);
            let child = build_tree_node(
                root,
                &entry_path,
                entry_name,
                entry_rel,
                &entry_meta,
                remaining_depth - 1,
                count,
            )?;
            children.push(child);
        }
    }

    Ok(TreeNode {
        name,
        path: rel,
        node_type: if is_dir { "dir" } else { "file" }.to_string(),
        size: if is_dir { 0 } else { meta.len() },
        mtime: metadata_mtime_ms(meta),
        children,
    })
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn crud_tree_mtime_conflict_and_root_delete_guard() {
        let tmp = TempDir::new().unwrap();
        let ws = WorkspaceService::new(tmp.path().to_path_buf()).unwrap();

        fs::create_dir_all(tmp.path().join(".git/objects")).unwrap();
        fs::write(tmp.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        ws.create("src", "dir", None).unwrap();
        ws.create("src/main.cpp", "file", Some("int main() { return 0; }\n"))
            .unwrap();
        ws.create("README.md", "file", Some("# Hello\n")).unwrap();

        let tree = ws.tree(".", 3).unwrap();
        assert_eq!(tree.node_type, "dir");
        // .git must be skipped, directories must come before files.
        let names: Vec<&str> = tree.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["src", "README.md"]);
        assert_eq!(tree.children[0].children[0].path, "src/main.cpp");

        let read = ws.read_file("src/main.cpp").unwrap();
        assert_eq!(read.language, "cpp");
        assert_eq!(read.encoding, "utf-8");

        let w1 = ws
            .write_file(
                "src/main.cpp",
                "int main() { return 1; }\n",
                Some(read.mtime),
            )
            .unwrap();
        assert!(w1.ok);

        // Stale mtime returns 409 Conflict.
        let stale = read.mtime.saturating_sub(5_000);
        let err = ws
            .write_file("src/main.cpp", "overwrite\n", Some(stale))
            .unwrap_err();
        assert_eq!(err.http_status(), 409);

        // Cannot delete root '.'.
        let del_root = ws.delete(".").unwrap_err();
        assert_eq!(del_root.http_status(), 400);

        // Traversal escape rejected.
        let esc = ws.read_file("../outside.txt").unwrap_err();
        assert!(matches!(esc.http_status(), 400 | 403));

        // Binary guard rejects NUL content.
        fs::write(tmp.path().join("bin.dat"), b"\x00\x01\x02\xff").unwrap();
        let bin_err = ws.read_file("bin.dat").unwrap_err();
        assert_eq!(bin_err.code(), "BINARY_FILE");

        // Rename and delete.
        assert_eq!(
            ws.rename("README.md", "NOTES.md").unwrap(),
            "NOTES.md".to_string()
        );
        ws.delete("NOTES.md").unwrap();
        assert_eq!(ws.read_file("NOTES.md").unwrap_err().http_status(), 404);
    }

    #[test]
    fn search_skips_git_and_binaries_and_reports_1based_utf8_col() {
        let tmp = TempDir::new().unwrap();
        let ws = WorkspaceService::new(tmp.path().to_path_buf()).unwrap();
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        fs::write(tmp.path().join(".git/secret"), "NovaNeedle\n").unwrap();
        fs::write(tmp.path().join("bin.o"), b"NovaNeedle\x00\x01\x02").unwrap();
        ws.create(
            "vn.cpp",
            "file",
            Some("// Xin chào\nconst char* msg = \"NovaNeedle\";\n"),
        )
        .unwrap();

        let hits = ws.search("novaneedle", false, false, 50).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "vn.cpp");
        assert_eq!(hits[0].line, 2);
        assert_eq!(hits[0].col, 20);

        assert!(ws.search("novaneedle", true, false, 50).unwrap().is_empty());
        assert_eq!(ws.search(r"Nova\w+", true, true, 50).unwrap().len(), 1);
        assert_eq!(
            ws.search("[unclosed", false, true, 50)
                .unwrap_err()
                .http_status(),
            400
        );
    }

    #[test]
    fn detect_language_covers_common_extensions() {
        assert_eq!(detect_language("src/main.cpp"), "cpp");
        assert_eq!(detect_language("inc/foo.hpp"), "cpp");
        assert_eq!(detect_language("a.c"), "c");
        assert_eq!(detect_language("CMakeLists.txt"), "cmake");
        assert_eq!(detect_language("Makefile"), "makefile");
        assert_eq!(detect_language("app.py"), "python");
        assert_eq!(detect_language("config.json"), "json");
        assert_eq!(detect_language("build.sh"), "shell");
    }
}
