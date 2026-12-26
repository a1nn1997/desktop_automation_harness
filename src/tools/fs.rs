//! Workspace-sandboxed filesystem tools.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{bail, Context, Result};
use regex::RegexBuilder;
use serde_json::json;

use super::{object_schema, opt_bool, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::CallToolResult;

pub(crate) const MAX_READ_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
];

/// A workspace root that every filesystem tool is confined to. The root can be
/// switched (e.g. by `enter_worktree` / `exit_worktree`); every clone shares it.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: Arc<RwLock<PathBuf>>,
    /// The root the workspace was created with (used to return from worktrees).
    initial_root: Arc<PathBuf>,
    /// Extra directories explicitly added with `/add-dir`. Files under these
    /// roots can be addressed by absolute path, in addition to the main root.
    extra_roots: Arc<RwLock<Vec<PathBuf>>>,
}

impl Workspace {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        std::fs::create_dir_all(root)
            .with_context(|| format!("creating workspace root {}", root.display()))?;
        let canonical = std::fs::canonicalize(root)
            .with_context(|| format!("canonicalizing {}", root.display()))?;
        let initial_root = Arc::new(canonical.clone());
        Ok(Self {
            root: Arc::new(RwLock::new(canonical)),
            initial_root,
            extra_roots: Arc::new(RwLock::new(Vec::new())),
        })
    }

    pub fn root(&self) -> PathBuf {
        self.root.read().expect("workspace root poisoned").clone()
    }

    pub fn initial_root(&self) -> PathBuf {
        (*self.initial_root).clone()
    }

    /// All roots allowed for file access: the active workspace root first, then
    /// any directories added with `/add-dir`.
    pub fn roots(&self) -> Vec<PathBuf> {
        let root = self.root();
        let mut out = vec![root.clone()];
        for extra in self
            .extra_roots
            .read()
            .expect("extra workspace roots poisoned")
            .iter()
        {
            if extra != &root && !out.contains(extra) {
                out.push(extra.clone());
            }
        }
        out
    }

    pub fn extra_roots(&self) -> Vec<PathBuf> {
        self.extra_roots
            .read()
            .expect("extra workspace roots poisoned")
            .clone()
    }

    /// Grant access to an additional directory (like Claude Code `/add-dir`).
    pub fn add_root(&self, root: impl AsRef<Path>) -> Result<PathBuf> {
        let root = root.as_ref();
        let canonical = std::fs::canonicalize(root)
            .with_context(|| format!("canonicalizing added directory {}", root.display()))?;
        if !canonical.is_dir() {
            bail!("`{}` is not a directory", root.display());
        }
        if canonical == self.root() {
            return Ok(canonical);
        }
        let mut extra = self
            .extra_roots
            .write()
            .expect("extra workspace roots poisoned");
        if !extra.contains(&canonical) {
            extra.push(canonical.clone());
        }
        Ok(canonical)
    }

    /// Swap the active workspace root (canonicalized).
    pub fn set_root(&self, root: impl AsRef<Path>) -> Result<()> {
        let canonical = std::fs::canonicalize(root.as_ref())
            .with_context(|| format!("canonicalizing {}", root.as_ref().display()))?;
        *self.root.write().expect("workspace root poisoned") = canonical;
        Ok(())
    }

    /// Resolve `path` inside the workspace. Rejects absolute paths outside the
    /// root (and extra `/add-dir` roots), `..` traversal and symlinks that point
    /// outside an allowed root.
    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        let roots = self.roots();
        let root = &roots[0];
        let raw = Path::new(path);
        let joined = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            root.join(raw)
        };
        let normalized = normalize_lexically(&joined);
        if !roots.iter().any(|r| normalized.starts_with(r)) {
            if roots.len() > 1 {
                bail!(
                    "path `{path}` is outside the workspace roots ({})",
                    roots
                        .iter()
                        .map(|r| r.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            bail!(
                "path `{path}` is outside the workspace root {}",
                root.display()
            );
        }
        // Symlink safety: canonicalize the nearest existing ancestor and verify it stays inside an allowed root.
        // Use symlink_metadata so a dangling symlink (exists() == false) is still detected and refused.
        let mut existing = normalized.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            match std::fs::symlink_metadata(existing) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        let canon = std::fs::canonicalize(existing).map_err(|_| {
                            anyhow::anyhow!(
                                "path `{path}` passes through a broken symlink at {}",
                                existing.display()
                            )
                        })?;
                        if !roots.iter().any(|r| canon.starts_with(r)) {
                            bail!("path `{path}` resolves outside the workspace root via symlink");
                        }
                        let mut out = canon;
                        for t in tail.into_iter().rev() {
                            out.push(t);
                        }
                        return Ok(out);
                    }
                    let canon = std::fs::canonicalize(existing)
                        .with_context(|| format!("canonicalizing {}", existing.display()))?;
                    if !roots.iter().any(|r| canon.starts_with(r)) {
                        bail!("path `{path}` resolves outside the workspace root via symlink");
                    }
                    let mut out = canon;
                    for t in tail.into_iter().rev() {
                        out.push(t);
                    }
                    return Ok(out);
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    match (existing.parent(), existing.file_name()) {
                        (Some(parent), Some(name)) => {
                            tail.push(name.to_os_string());
                            existing = parent;
                        }
                        _ => bail!("cannot resolve path `{path}`"),
                    }
                }
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("inspecting path {}", existing.display()));
                }
            }
        }
    }

    pub fn relative(&self, path: &Path) -> String {
        let root = self.root();
        path.strip_prefix(&root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

/// Stream a line range from a text file without loading the whole file into
/// memory. Returns the selected `(1-based line number, text)` pairs and the
/// total number of lines seen.
pub(crate) fn read_text_lines(
    path: &Path,
    offset: usize,
    limit: usize,
) -> Result<(Vec<(usize, String)>, usize)> {
    use std::io::{BufRead, BufReader, Read};
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut head = [0u8; 8192];
    let n = file.read(&mut head).unwrap_or(0);
    if looks_binary(&head[..n]) {
        bail!("{} looks like a binary file", path.display());
    }
    drop(file);
    let file = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line_no = 0usize;
    let mut selected = Vec::new();
    let offset = offset.max(1);
    let limit = limit.max(1);
    loop {
        let mut raw = Vec::new();
        let read = reader
            .read_until(b'\n', &mut raw)
            .with_context(|| format!("reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        if raw.last() == Some(&b'\n') {
            raw.pop();
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
        }
        line_no += 1;
        if line_no >= offset && selected.len() < limit {
            selected.push((line_no, String::from_utf8_lossy(&raw).into_owned()));
        }
    }
    Ok((selected, line_no))
}

fn walk_dir_depth_first(
    ws: &Workspace,
    dir: &Path,
    level: usize,
    depth: usize,
    lines: &mut Vec<String>,
    entries_seen: &mut usize,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        if *entries_seen >= 2000 {
            lines.push("… [listing truncated at 2000 entries]".to_string());
            return;
        }
        *entries_seen += 1;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let indent = "  ".repeat(level);
        if meta.is_dir() {
            lines.push(format!("{indent}{name}/"));
            if level + 1 < depth && !SKIP_DIRS.contains(&name.as_str()) {
                walk_dir_depth_first(ws, &path, level + 1, depth, lines, entries_seen);
            }
        } else {
            lines.push(format!("{indent}{name} ({} bytes)", meta.len()));
        }
    }
}

/// Register `read_file`, `write_file`, `edit_file`, `list_dir` and `grep`.
pub fn register(registry: &ToolRegistry, workspace: Arc<Workspace>) {
    // read_file
    {
        let ws = workspace.clone();
        registry.register_fn(
            "read_file",
            "Read a UTF-8 text file inside the workspace. Returns raw file contents (optionally a line range).",
            object_schema(
                json!({
                    "path": {"type": "string", "description": "Workspace-relative (or absolute inside workspace) file path"},
                    "offset": {"type": "integer", "minimum": 1, "description": "1-based first line to return"},
                    "limit": {"type": "integer", "minimum": 1, "description": "Maximum number of lines (default 2000)"}
                }),
                &["path"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = ws.resolve(req_str(&args, "path")?)?;
                    let meta = tokio::fs::metadata(&path).await.with_context(|| format!("stat {}", path.display()))?;
                    if meta.is_dir() {
                        bail!("{} is a directory (use list_dir)", ws.relative(&path));
                    }
                    let offset = opt_u64(&args, "offset")?.unwrap_or(1).max(1) as usize;
                    let limit = opt_u64(&args, "limit")?.unwrap_or(2000).max(1) as usize;
                    let (selected, total_lines) = read_text_lines(&path, offset, limit)?;
                    if selected.is_empty() {
                        let msg = if total_lines == 0 {
                            format!("(file is empty; 0 lines) [lines {offset}-{offset} of 0]")
                        } else {
                            format!(
                                "offset {offset} is past end of file ({total_lines} line(s) total)"
                            )
                        };
                        return Ok(CallToolResult::text(msg));
                    }
                    let start = selected[0].0;
                    let end = selected.last().map(|(n, _)| *n).unwrap_or(start);
                    let mut out = selected
                        .iter()
                        .map(|(_, line)| line.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if offset > 1 || end < total_lines || start != offset {
                        out.push_str(&format!("\n\n[lines {start}-{end} of {total_lines}]"));
                    }
                    Ok(CallToolResult::text(out))
                }
            },
        );
    }

    // write_file
    {
        let ws = workspace.clone();
        registry.register_fn(
            "write_file",
            "Create or overwrite a UTF-8 file inside the workspace, creating parent directories as needed.",
            object_schema(
                json!({
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                }),
                &["path", "content"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = ws.resolve(req_str(&args, "path")?)?;
                    let content = req_str(&args, "content")?;
                    if let Some(parent) = path.parent() {
                        tokio::fs::create_dir_all(parent).await.with_context(|| format!("creating {}", parent.display()))?;
                    }
                    tokio::fs::write(&path, content).await.with_context(|| format!("writing {}", path.display()))?;
                    Ok(CallToolResult::text(format!(
                        "Wrote {} bytes to {}",
                        content.len(),
                        ws.relative(&path)
                    )))
                }
            },
        );
    }

    // edit_file
    {
        let ws = workspace.clone();
        registry.register_fn(
            "edit_file",
            "Replace an exact text snippet in a workspace file. Fails if `old` is missing or ambiguous unless `replace_all` is true.",
            object_schema(
                json!({
                    "path": {"type": "string"},
                    "old": {"type": "string", "description": "Exact text to find"},
                    "new": {"type": "string", "description": "Replacement text"},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)"}
                }),
                &["path", "old", "new"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = ws.resolve(req_str(&args, "path")?)?;
                    let old = req_str(&args, "old")?;
                    let new = req_str(&args, "new")?;
                    if old.is_empty() {
                        bail!("`old` must not be empty");
                    }
                    let replace_all = opt_bool(&args, "replace_all")?.unwrap_or(false);
                    let content = tokio::fs::read_to_string(&path)
                        .await
                        .with_context(|| format!("reading {}", ws.relative(&path)))?;
                    let count = content.matches(old).count();
                    if count == 0 {
                        bail!("`old` text not found in {}", ws.relative(&path));
                    }
                    if count > 1 && !replace_all {
                        bail!(
                            "`old` text occurs {count} times in {}; provide more context or set replace_all",
                            ws.relative(&path)
                        );
                    }
                    let updated = if replace_all { content.replace(old, new) } else { content.replacen(old, new, 1) };
                    tokio::fs::write(&path, updated).await?;
                    Ok(CallToolResult::text(format!(
                        "Replaced {} occurrence(s) in {}",
                        if replace_all { count } else { 1 },
                        ws.relative(&path)
                    )))
                }
            },
        );
    }

    // list_dir
    {
        let ws = workspace.clone();
        registry.register_fn(
            "list_dir",
            "List files and directories under a workspace path (up to the given depth).",
            object_schema(
                json!({
                    "path": {"type": "string", "description": "Directory relative to the workspace root (default \".\")"},
                    "depth": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Recursion depth (default 1)"}
                }),
                &[],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let rel = opt_str(&args, "path").unwrap_or(".");
                    let start = ws.resolve(rel)?;
                    let depth = opt_u64(&args, "depth")?.unwrap_or(1).clamp(1, 5) as usize;
                    let mut lines = Vec::new();
                    let mut entries_seen = 0usize;
                    walk_dir_depth_first(
                        &ws,
                        &start,
                        0,
                        depth,
                        &mut lines,
                        &mut entries_seen,
                    );
                    if lines.is_empty() {
                        lines.push("(empty directory)".into());
                    }
                    let root_label = {
                        let rel = ws.relative(&start);
                        if rel.is_empty() {
                            ".".to_string()
                        } else {
                            format!("{rel}/")
                        }
                    };
                    Ok(CallToolResult::text(format!(
                        "{root_label}\n{}",
                        lines.join("\n")
                    )))
                }
            },
        );
    }

    // grep
    {
        let ws = workspace.clone();
        registry.register_fn(
            "grep",
            "Search workspace files with a regular expression. Returns `path:line: text` matches.",
            object_schema(
                json!({
                    "pattern": {"type": "string", "description": "Regular expression (Rust regex syntax)"},
                    "path": {"type": "string", "description": "File or directory to search (default workspace root)"},
                    "include": {"type": "string", "description": "Only search files whose name ends with this suffix, e.g. \".rs\""},
                    "max_results": {"type": "integer", "minimum": 1, "description": "Maximum matches (default 100)"}
                }),
                &["pattern"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let pattern = req_str(&args, "pattern")?;
                    let re = RegexBuilder::new(pattern)
                        .size_limit(4 * 1024 * 1024)
                        .build()
                        .with_context(|| format!("invalid regex `{pattern}`"))?;
                    let start = ws.resolve(opt_str(&args, "path").unwrap_or("."))?;
                    let include = opt_str(&args, "include").map(str::to_string);
                    let max_results = opt_u64(&args, "max_results")?.unwrap_or(100).clamp(1, 2000) as usize;
                    let include_globs: Option<Vec<regex::Regex>> = match include.as_deref() {
                        Some(p) if p.contains(['*', '?', '[', '{']) => Some(
                            super::fs_extended::compile_glob(p)?
                                .into_iter()
                                .filter_map(|b| b.build().ok())
                                .collect(),
                        ),
                        _ => None,
                    };
                    let mut hits: Vec<String> = Vec::new();
                    let mut files_scanned = 0usize;

                    let mut files: Vec<PathBuf> = Vec::new();
                    if start.is_file() {
                        files.push(start.clone());
                    } else {
                        let mut stack = vec![start.clone()];
                        let mut dirs_seen = 0usize;
                        while let Some(dir) = stack.pop() {
                            dirs_seen += 1;
                            if dirs_seen > 5000 || files.len() > 20000 {
                                break;
                            }
                            let Ok(mut rd) = tokio::fs::read_dir(&dir).await else { continue };
                            while let Ok(Some(entry)) = rd.next_entry().await {
                                let name = entry.file_name().to_string_lossy().to_string();
                                let path = entry.path();
                                let Ok(ft) = entry.file_type().await else { continue };
                                if ft.is_symlink() {
                                    continue;
                                }
                                if ft.is_dir() {
                                    if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                                        stack.push(path);
                                    }
                                } else if ft.is_file() {
                                    files.push(path);
                                }
                            }
                        }
                        files.sort();
                    }

                    'outer: for file in files {
                        let rel = ws.relative(&file);
                        if let Some(include) = &include {
                            let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                            let is_glob = include.contains('*') || include.contains('?') || include.contains('[') || include.contains('{');
                            if is_glob {
                                let matched = include_globs
                                    .as_ref()
                                    .map(|globs| {
                                        globs.iter().any(|re| {
                                            re.is_match(&rel)
                                                || (!include.contains('/') && re.is_match(&name))
                                        })
                                    })
                                    .unwrap_or(false);
                                if !matched {
                                    continue;
                                }
                            } else if !name.ends_with(include.as_str()) {
                                continue;
                            }
                        }
                        let Ok(meta) = tokio::fs::metadata(&file).await else { continue };
                        if meta.len() > MAX_GREP_FILE_BYTES {
                            continue;
                        }
                        let Ok(bytes) = tokio::fs::read(&file).await else { continue };
                        if looks_binary(&bytes) {
                            continue;
                        }
                        files_scanned += 1;
                        let text = String::from_utf8_lossy(&bytes);
                        for (idx, line) in text.lines().enumerate() {
                            if re.is_match(line) {
                                hits.push(format!("{rel}:{}: {}", idx + 1, truncate_chars(line, 400)));
                                if hits.len() >= max_results {
                                    hits.push(format!("… stopped after {max_results} matches"));
                                    break 'outer;
                                }
                            }
                        }
                    }
                    if hits.is_empty() {
                        Ok(CallToolResult::text(format!("No matches ({files_scanned} files searched)")))
                    } else {
                        Ok(CallToolResult::text(format!(
                            "{}\n\n({files_scanned} files searched)",
                            hits.join("\n")
                        )))
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sandbox_blocks_escape_and_tools_work() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        assert!(ws.resolve("../outside.txt").is_err());
        assert!(ws.resolve("/etc/passwd").is_err());
        assert!(ws.resolve("sub/../../outside.txt").is_err());

        let reg = ToolRegistry::new();
        register(&reg, ws.clone());

        let r = reg
            .call(
                "write_file",
                json!({"path": "src/a.txt", "content": "hello\nworld\n"}),
            )
            .await
            .unwrap();
        assert!(!r.is_error, "{}", r.joined_text());

        let r = reg
            .call(
                "edit_file",
                json!({"path": "src/a.txt", "old": "world", "new": "mcp"}),
            )
            .await
            .unwrap();
        assert!(!r.is_error, "{}", r.joined_text());

        let r = reg
            .call("read_file", json!({"path": "src/a.txt"}))
            .await
            .unwrap();
        assert_eq!(r.joined_text(), "hello\nmcp");

        let r = reg
            .call("grep", json!({"pattern": "^m", "include": ".txt"}))
            .await
            .unwrap();
        assert!(
            r.joined_text().contains("src/a.txt:2: mcp"),
            "{}",
            r.joined_text()
        );

        let r = reg
            .call("list_dir", json!({"path": ".", "depth": 2}))
            .await
            .unwrap();
        assert!(r.joined_text().contains("src/"), "{}", r.joined_text());
        assert!(r.joined_text().contains("a.txt"), "{}", r.joined_text());

        let r = reg
            .call("read_file", json!({"path": "../../etc/passwd"}))
            .await
            .unwrap();
        assert!(r.is_error);
    }

    #[tokio::test]
    async fn ambiguous_edit_requires_replace_all() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        std::fs::write(ws.root().join("f.txt"), "x x x").unwrap();
        let reg = ToolRegistry::new();
        register(&reg, ws);

        let err = reg
            .call(
                "edit_file",
                json!({"path": "f.txt", "old": "x", "new": "y"}),
            )
            .await
            .unwrap();
        assert!(err.is_error);
        let ok = reg
            .call(
                "edit_file",
                json!({"path": "f.txt", "old": "x", "new": "y", "replace_all": true}),
            )
            .await
            .unwrap();
        assert!(!ok.is_error);
        let read = reg
            .call("read_file", json!({"path": "f.txt"}))
            .await
            .unwrap();
        assert_eq!(read.joined_text(), "y y y");
    }
}
