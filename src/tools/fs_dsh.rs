//! DeepSeek Harness-compatible filesystem tools: `read`, `write`, `edit`,
//! `read_image`, `glob`, `apply_patch` and `str_replace_editor`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use regex::RegexBuilder;
use serde_json::{json, Value};

use super::fs::{looks_binary, Workspace, MAX_READ_BYTES, SKIP_DIRS};
use super::{object_schema, opt_bool, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::{CallToolResult, Content};

const GLOB_LIMIT: usize = 100;
const EDITOR_CLIP_CHARS: usize = 16_000;

fn read_file_common(
    ws: &Workspace,
    path_arg: &str,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Result<CallToolResult> {
    let path = ws.resolve(path_arg)?;
    let meta = std::fs::metadata(&path).with_context(|| format!("stat {}", path.display()))?;
    if meta.is_dir() {
        bail!("{} is a directory", ws.relative(&path));
    }
    let offset = offset.unwrap_or(1).max(1) as usize;
    let limit = limit.unwrap_or(2000).max(1) as usize;
    let (selected, total) = super::fs::read_text_lines(&path, offset, limit)?;
    if selected.is_empty() {
        let msg = if total == 0 {
            format!("(file is empty; 0 lines) [lines {offset}-{offset} of 0]")
        } else {
            format!("offset {offset} is past end of file ({total} line(s) total)")
        };
        return Ok(CallToolResult::text(msg));
    }
    let start = selected[0].0;
    let end = selected.last().map(|(n, _)| *n).unwrap_or(start);
    let body = selected
        .iter()
        .map(|(n, line)| format!("{n:>6}\t{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = body;
    if offset > 1 || end < total || start != offset {
        out.push_str(&format!("\n\n[lines {start}-{end} of {total}]"));
    }
    Ok(CallToolResult::text(out))
}

fn write_file_common(ws: &Workspace, path_arg: &str, content: &str) -> Result<CallToolResult> {
    let path = ws.resolve(path_arg)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(CallToolResult::text(format!(
        "Wrote {} bytes to {}",
        content.len(),
        ws.relative(&path)
    )))
}

fn edit_file_common(
    ws: &Workspace,
    path_arg: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<CallToolResult> {
    let path = ws.resolve(path_arg)?;
    if old.is_empty() {
        bail!("`old_string` must not be empty");
    }
    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", ws.relative(&path)))?;
    let count = content.matches(old).count();
    if count == 0 {
        bail!("`old_string` was not found in {}", ws.relative(&path));
    }
    if count > 1 && !replace_all {
        bail!(
            "`old_string` occurs {count} times in {}; provide more context or set replace_all",
            ws.relative(&path)
        );
    }
    let updated = if replace_all {
        content.replace(old, new)
    } else {
        content.replacen(old, new, 1)
    };
    std::fs::write(&path, updated).with_context(|| format!("writing {}", ws.relative(&path)))?;
    Ok(CallToolResult::text(format!(
        "Replaced {} occurrence(s) in {}",
        if replace_all { count } else { 1 },
        ws.relative(&path)
    )))
}

fn expand_braces(pattern: &str) -> Vec<String> {
    // Expand the first top-level `{a,b}` group, recursively, capped.
    let chars: Vec<char> = pattern.chars().collect();
    let mut depth = 0i32;
    let mut start = None;
    let mut end = None;
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => {
                if depth == 0 {
                    start = Some(i);
                    cur.clear();
                } else {
                    cur.push(c);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    parts.push(cur.clone());
                    cur.clear();
                    end = Some(i);
                    break;
                } else {
                    cur.push(c);
                }
            }
            ',' if depth == 1 => {
                parts.push(cur.clone());
                cur.clear();
            }
            _ => {
                if depth > 0 {
                    cur.push(c);
                }
            }
        }
        i += 1;
    }
    if let (Some(s), Some(e), false) = (start, end, parts.is_empty()) {
        let prefix: String = chars[..s].iter().collect();
        let suffix: String = chars[e + 1..].iter().collect();
        let mut out = Vec::new();
        for part in parts {
            for expanded in expand_braces(&format!("{prefix}{part}{suffix}")) {
                out.push(expanded);
                if out.len() > 256 {
                    return out;
                }
            }
        }
        return out;
    }
    vec![pattern.to_string()]
}

fn glob_to_regex(pattern: &str, basename_mode: bool) -> Result<String> {
    let mut out = String::new();
    if basename_mode {
        out.push_str("(?:^|/)");
    } else {
        out.push('^');
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // `**/` matches zero or more directories; bare `**` matches anything.
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        out.push_str("(?:.*/)?");
                        i += 3;
                        continue;
                    }
                    out.push_str(".*");
                    i += 2;
                    while i < chars.len() && chars[i] == '*' {
                        i += 1;
                    }
                    continue;
                }
                out.push_str("[^/]*");
            }
            '?' => out.push_str("[^/]"),
            '[' => {
                // Find closing bracket.
                let mut j = i + 1;
                let mut class = String::from("[");
                if j < chars.len() && (chars[j] == '!' || chars[j] == '^') {
                    class.push('^');
                    j += 1;
                }
                if j < chars.len() && chars[j] == ']' {
                    class.push_str("\\]");
                    j += 1;
                }
                let mut closed = false;
                while j < chars.len() {
                    if chars[j] == ']' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if chars[j] == '\\' {
                        class.push_str("\\\\");
                    } else {
                        class.push(chars[j]);
                    }
                    j += 1;
                }
                if closed {
                    class.push(']');
                    out.push_str(&class);
                    i = j;
                    continue;
                }
                out.push_str("\\[");
            }
            _ => {
                out.push_str(&regex::escape(&c.to_string()));
            }
        }
        i += 1;
    }
    out.push('$');
    Ok(out)
}

pub(crate) fn compile_glob(pattern: &str) -> Result<Vec<RegexBuilder>> {
    let basename_mode = !pattern.contains('/');
    let pattern = pattern.trim_start_matches("./").trim_start_matches('/');
    let mut builders = Vec::new();
    for expanded in expand_braces(pattern) {
        let regex = glob_to_regex(&expanded, basename_mode)?;
        let mut b = RegexBuilder::new(&regex);
        b.size_limit(4 * 1024 * 1024);
        builders.push(b);
    }
    Ok(builders)
}

#[derive(Debug)]
enum PatchOp {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
        end_of_file: bool,
    },
}

#[derive(Debug)]
struct Hunk {
    anchor: Option<String>,
    old: Vec<String>,
    new: Vec<String>,
}

fn parse_patch(input: &str) -> Result<Vec<PatchOp>> {
    let normalized = input.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() && lines[idx].trim().is_empty() {
        idx += 1;
    }
    if idx >= lines.len() || lines[idx].trim() != "*** Begin Patch" {
        bail!("patch must start with `*** Begin Patch`");
    }
    idx += 1;
    let mut ops: Vec<PatchOp> = Vec::new();
    let mut saw_end = false;
    while idx < lines.len() {
        let line = lines[idx];
        if line.trim() == "*** End Patch" {
            saw_end = true;
            break;
        }
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            let path = rest.trim().to_string();
            idx += 1;
            let mut content_lines = Vec::new();
            while idx < lines.len() && !lines[idx].starts_with("*** ") {
                let l = lines[idx];
                if let Some(stripped) = l.strip_prefix('+') {
                    content_lines.push(stripped.to_string());
                } else if l.is_empty() {
                    content_lines.push(String::new());
                } else {
                    bail!("invalid Add File line (expected `+` prefix): `{l}`");
                }
                idx += 1;
            }
            ops.push(PatchOp::Add {
                path,
                lines: content_lines,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            ops.push(PatchOp::Delete {
                path: rest.trim().to_string(),
            });
            idx += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("*** Update File: ") {
            let path = rest.trim().to_string();
            idx += 1;
            let mut move_to = None;
            let mut end_of_file = false;
            if idx < lines.len() {
                if let Some(dest) = lines[idx].strip_prefix("*** Move to: ") {
                    move_to = Some(dest.trim().to_string());
                    idx += 1;
                }
            }
            let mut hunks: Vec<Hunk> = Vec::new();
            let mut cur_hunk: Option<Hunk> = None;
            while idx < lines.len() {
                let l = lines[idx];
                if l.starts_with("*** ") && l.trim() != "*** End of File" {
                    break;
                }
                if l.trim() == "*** End of File" {
                    end_of_file = true;
                    idx += 1;
                    continue;
                }
                if let Some(rest) = l.strip_prefix("@@") {
                    if let Some(h) = cur_hunk.take() {
                        hunks.push(h);
                    }
                    let anchor = rest.trim();
                    cur_hunk = Some(Hunk {
                        anchor: if anchor.is_empty() {
                            None
                        } else {
                            Some(anchor.to_string())
                        },
                        old: Vec::new(),
                        new: Vec::new(),
                    });
                    idx += 1;
                    continue;
                }
                let hunk = cur_hunk.get_or_insert_with(|| Hunk {
                    anchor: None,
                    old: Vec::new(),
                    new: Vec::new(),
                });
                if let Some(stripped) = l.strip_prefix('+') {
                    hunk.new.push(stripped.to_string());
                } else if let Some(stripped) = l.strip_prefix('-') {
                    hunk.old.push(stripped.to_string());
                } else if let Some(stripped) = l.strip_prefix(' ') {
                    hunk.old.push(stripped.to_string());
                    hunk.new.push(stripped.to_string());
                } else if l.is_empty() {
                    // Treat bare empty lines in a hunk as context empty line.
                    hunk.old.push(String::new());
                    hunk.new.push(String::new());
                } else {
                    bail!("invalid patch line in Update File: `{l}`");
                }
                idx += 1;
            }
            if let Some(h) = cur_hunk.take() {
                hunks.push(h);
            }
            if hunks.is_empty() && move_to.is_none() {
                bail!("Update File for `{path}` has no hunks");
            }
            ops.push(PatchOp::Update {
                path,
                move_to,
                hunks,
                end_of_file,
            });
            continue;
        }
        if line.trim().is_empty() || line.starts_with("@@") {
            idx += 1;
            continue;
        }
        bail!("unexpected patch line: `{line}`");
    }
    if !saw_end {
        bail!("patch must end with `*** End Patch`");
    }
    Ok(ops)
}

fn find_subsequence(haystack: &[String], needle: &[String], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn apply_update(existing: &str, hunks: &[Hunk], end_of_file: bool) -> Result<(String, usize)> {
    let trailing_newline = existing.ends_with('\n');
    let crlf = existing.contains("\r\n");
    let ending = if crlf { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let mut cursor = 0usize;
    let mut first_changed_line = 0usize;
    for (hunk_no, hunk) in hunks.iter().enumerate() {
        let pos: usize = if let Some(anchor) = hunk
            .anchor
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            let anchor_idx = (cursor..lines.len())
                .find(|&i| lines[i].contains(anchor))
                .or_else(|| (0..lines.len()).find(|&i| lines[i].contains(anchor)))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "hunk #{} anchor `{anchor}` was not found in the file",
                        hunk_no + 1
                    )
                })?;
            let mut found = find_subsequence(&lines, &hunk.old, anchor_idx);
            if found.is_none() && end_of_file && hunk_no + 1 == hunks.len() && hunk.old.is_empty() {
                found = Some(lines.len());
            }
            found.ok_or_else(|| {
                anyhow::anyhow!(
                    "hunk #{} did not match after anchor `{anchor}`",
                    hunk_no + 1
                )
            })?
        } else {
            let from_cursor = find_subsequence(&lines, &hunk.old, cursor);
            // Check ambiguity when no anchor disambiguates the location.
            let matches = if hunk.old.is_empty() {
                Vec::new()
            } else {
                let mut found = Vec::new();
                let mut from = 0usize;
                while let Some(i) = find_subsequence(&lines, &hunk.old, from) {
                    found.push(i);
                    if found.len() > 1 {
                        break;
                    }
                    from = i + 1;
                }
                found
            };
            if from_cursor.is_some() && matches.len() > 1 {
                bail!(
                    "hunk #{} is ambiguous (matches multiple locations); add a @@ anchor line",
                    hunk_no + 1
                );
            }
            let mut found = from_cursor.or_else(|| find_subsequence(&lines, &hunk.old, 0));
            if found.is_none() && end_of_file && hunk_no + 1 == hunks.len() && hunk.old.is_empty() {
                found = Some(lines.len());
            }
            let Some(found) = found else {
                bail!("hunk #{} did not match the file contents", hunk_no + 1);
            };
            // If the fallback from position 0 found more than one match, refuse.
            if from_cursor.is_none() && find_subsequence(&lines, &hunk.old, found + 1).is_some() {
                bail!(
                    "hunk #{} is ambiguous (matches multiple locations); add a @@ anchor line",
                    hunk_no + 1
                );
            }
            found
        };
        if first_changed_line == 0 {
            first_changed_line = pos + 1;
        }
        lines.splice(pos..pos + hunk.old.len(), hunk.new.iter().cloned());
        cursor = pos + hunk.new.len();
    }
    let mut out = lines.join(ending);
    if trailing_newline {
        out.push_str(ending);
    }
    Ok((out, first_changed_line.max(1)))
}

fn apply_patch_common(ws: &Workspace, input: &str) -> Result<CallToolResult> {
    let ops = parse_patch(input)?;
    // Track the planned final contents in memory so later operations in the
    // same patch see earlier Add/Update/Move results; no disk writes happen
    // until every operation has validated.
    let mut pending: std::collections::BTreeMap<PathBuf, String> =
        std::collections::BTreeMap::new();
    let mut delete_paths: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    let mut summaries: Vec<String> = Vec::new();
    for op in ops {
        match op {
            PatchOp::Add { path, lines } => {
                let resolved = ws.resolve(&path)?;
                let mut body = lines.join("\n");
                if !body.is_empty() && !body.ends_with('\n') {
                    body.push('\n');
                }
                let exists_on_disk = std::fs::symlink_metadata(&resolved).is_ok();
                if pending.contains_key(&resolved)
                    || (exists_on_disk && !delete_paths.contains(&resolved))
                {
                    bail!("Add File target `{path}` already exists");
                }
                pending.insert(resolved.clone(), body);
                delete_paths.remove(&resolved);
                summaries.push(format!("A {}", ws.relative(&resolved)));
            }
            PatchOp::Delete { path } => {
                let resolved = ws.resolve(&path)?;
                let in_pending = pending.remove(&resolved).is_some();
                let exists_on_disk = std::fs::symlink_metadata(&resolved).is_ok();
                if !in_pending && !exists_on_disk {
                    bail!("Delete File target `{path}` does not exist");
                }
                if exists_on_disk {
                    delete_paths.insert(resolved.clone());
                }
                summaries.push(format!("D {}", ws.relative(&resolved)));
            }
            PatchOp::Update {
                path,
                move_to,
                hunks,
                end_of_file,
            } => {
                let resolved = ws.resolve(&path)?;
                let existing = if let Some(content) = pending.get(&resolved) {
                    content.clone()
                } else {
                    std::fs::read_to_string(&resolved)
                        .with_context(|| format!("reading {}", ws.relative(&resolved)))?
                };
                let (updated, line) = apply_update(&existing, &hunks, end_of_file)?;
                let dest = match &move_to {
                    Some(m) => ws.resolve(m)?,
                    None => resolved.clone(),
                };
                if dest != resolved {
                    pending.remove(&resolved);
                    if std::fs::symlink_metadata(&resolved).is_ok() {
                        delete_paths.insert(resolved.clone());
                    }
                    summaries.push(format!(
                        "M {} -> {} (line {line})",
                        ws.relative(&resolved),
                        ws.relative(&dest)
                    ));
                } else {
                    summaries.push(format!("M {} (line {line})", ws.relative(&resolved)));
                }
                pending.insert(dest.clone(), updated);
                delete_paths.remove(&dest);
            }
        }
    }
    let writes: Vec<(PathBuf, String)> = pending.into_iter().collect();
    let deletes: Vec<PathBuf> = delete_paths
        .into_iter()
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .collect();
    // Snapshot originals for rollback.
    let mut originals: std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> =
        std::collections::BTreeMap::new();
    for (path, _) in &writes {
        originals
            .entry(path.clone())
            .or_insert_with(|| std::fs::read(path).ok());
    }
    for path in &deletes {
        originals
            .entry(path.clone())
            .or_insert_with(|| std::fs::read(path).ok());
    }
    static PATCH_TMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut temps: Vec<(PathBuf, PathBuf)> = Vec::new();
    let apply_result: Result<()> = (|| {
        for (path, content) in &writes {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            let tmp = path.with_file_name(format!(
                ".{name}.patch-{}-{}",
                std::process::id(),
                PATCH_TMP.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ));
            std::fs::write(&tmp, content)
                .with_context(|| format!("writing temp file {}", tmp.display()))?;
            temps.push((tmp, path.clone()));
        }
        for (tmp, dest) in &temps {
            std::fs::rename(tmp, dest).with_context(|| format!("replacing {}", dest.display()))?;
        }
        for path in &deletes {
            if path.exists() {
                std::fs::remove_file(path)
                    .with_context(|| format!("deleting {}", path.display()))?;
            }
        }
        Ok(())
    })();
    if apply_result.is_err() {
        for (tmp, _) in &temps {
            let _ = std::fs::remove_file(tmp);
        }
        // Restore every touched path to its pre-patch state.
        for (path, original) in &originals {
            match original {
                Some(bytes) => {
                    let _ = std::fs::write(path, bytes);
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
    apply_result?;
    Ok(CallToolResult::text(format!(
        "Success. Updated the following files:\n{}",
        summaries.join("\n")
    )))
}

fn editor_view(
    ws: &Workspace,
    path: &Path,
    view_range: Option<(usize, Option<usize>)>,
) -> Result<String> {
    if path.is_dir() {
        let mut out = String::new();
        let mut stack = vec![(path.to_path_buf(), 0usize)];
        while let Some((dir, level)) = stack.pop() {
            let mut children: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).collect();
            children.sort_by_key(|e| e.file_name());
            for entry in children {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let p = entry.path();
                let rel = ws.relative(&p);
                if p.is_dir() {
                    out.push_str(&format!("{rel}/\n"));
                    if level + 1 < 2 && !SKIP_DIRS.contains(&name.as_str()) {
                        stack.push((p, level + 1));
                    }
                } else {
                    out.push_str(&format!("{rel}\n"));
                }
            }
        }
        return Ok(truncate_chars(&out, EDITOR_CLIP_CHARS));
    }
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_READ_BYTES {
        bail!("file is too large ({} bytes)", meta.len());
    }
    let bytes = std::fs::read(path)?;
    if looks_binary(&bytes) {
        bail!("{} is a binary file", ws.relative(path));
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let (start, end) = match view_range {
        Some((s, e)) => {
            let start = s.max(1);
            let end = e
                .map(|e| {
                    if e == usize::MAX {
                        lines.len()
                    } else {
                        e.min(lines.len())
                    }
                })
                .unwrap_or(lines.len());
            (start, end)
        }
        None => (1, lines.len()),
    };
    if start > lines.len() {
        bail!(
            "view_range start {start} exceeds file line count {}",
            lines.len()
        );
    }
    let mut out = String::new();
    for (i, line) in lines
        .iter()
        .enumerate()
        .skip(start - 1)
        .take(end.saturating_sub(start - 1))
    {
        out.push_str(&format!("{:>6}\t{}\n", i + 1, line));
    }
    if out.chars().count() > EDITOR_CLIP_CHARS {
        out = truncate_chars(&out, EDITOR_CLIP_CHARS);
        out.push_str("\n<response clipped>");
    }
    Ok(out)
}

/// Register the DSH-compatible filesystem tools.
pub fn register(registry: &ToolRegistry, workspace: Arc<Workspace>, data_dir: PathBuf) {
    // read
    {
        let ws = workspace.clone();
        registry.register_fn(
            "read",
            "Read a UTF-8 text file and return line-numbered content.",
            object_schema(
                json!({
                    "file_path": {"type": "string", "description": "Path to read, resolved by the filesystem backend."},
                    "offset": {"type": "number", "description": "1-based first line to return. Defaults to 1."},
                    "limit": {"type": "number", "description": "Maximum number of lines to return. Defaults to 2000."}
                }),
                &["file_path"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = opt_str(&args, "file_path").or_else(|| opt_str(&args, "path")).ok_or_else(|| anyhow!("missing required string argument `file_path`"))?;
                    read_file_common(&ws, path, opt_u64(&args, "offset")?, opt_u64(&args, "limit")?)
                }
            },
        );
    }
    // write
    {
        let ws = workspace.clone();
        registry.register_fn(
            "write",
            "Create or fully replace a UTF-8 text file.",
            object_schema(
                json!({
                    "file_path": {"type": "string", "description": "Path to write, resolved by the filesystem backend. Provide `file_path` before `content` in the arguments."},
                    "content": {"type": "string", "description": "Full UTF-8 text content to write."}
                }),
                &["file_path", "content"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = opt_str(&args, "file_path").or_else(|| opt_str(&args, "path")).ok_or_else(|| anyhow!("missing required string argument `file_path`"))?;
                    write_file_common(&ws, path, req_str(&args, "content")?)
                }
            },
        );
    }
    // edit
    {
        let ws = workspace.clone();
        registry.register_fn(
            "edit",
            "Edit an existing UTF-8 text file by replacing literal text.",
            object_schema(
                json!({
                    "file_path": {"type": "string", "description": "Path to edit, resolved by the filesystem backend. Provide `file_path` before `old_string` and `new_string` in the arguments."},
                    "old_string": {"type": "string", "description": "Literal text to replace."},
                    "new_string": {"type": "string", "description": "Literal replacement text. Use an empty string to delete the match."},
                    "replace_all": {"type": "boolean", "description": "Replace all matches. Defaults to false; when false, old_string must appear exactly once."}
                }),
                &["file_path", "old_string", "new_string"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path = opt_str(&args, "file_path").or_else(|| opt_str(&args, "path")).ok_or_else(|| anyhow!("missing required string argument `file_path`"))?;
                    let old = req_str(&args, "old_string")?;
                    let new = req_str(&args, "new_string")?;
                    let replace_all = opt_bool(&args, "replace_all")?.unwrap_or(false);
                    edit_file_common(&ws, path, old, new, replace_all)
                }
            },
        );
    }
    // read_image
    {
        let ws = workspace.clone();
        registry.register_fn(
            "read_image",
            "Read a PNG/JPEG/WebP/GIF file and return the image itself. Do not install image libraries or create thumbnails to inspect an image.",
            object_schema(
                json!({
                    "file_path": {"type": "string", "description": "Path to the image file, resolved by the filesystem backend."}
                }),
                &["file_path"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let path_arg = opt_str(&args, "file_path")
                        .or_else(|| opt_str(&args, "path"))
                        .ok_or_else(|| anyhow!("missing required string argument `file_path`"))?;
                    let path = ws.resolve(path_arg)?;
                    let rel = ws.relative(&path);
                    let cancel = crate::image_validation::current_cancel_flag();
                    let validated = crate::image_validation::validate_image_file_async(
                        &path,
                        crate::image_validation::ImageLimits::default(),
                        cancel,
                    )
                    .await
                    .with_context(|| format!("could not read image `{rel}`"))?;
                    let data =
                        base64::engine::general_purpose::STANDARD.encode(&validated.bytes);
                    let info = validated.info;
                    Ok(CallToolResult {
                        content: vec![
                            Content::text(format!(
                                "Image {} ({}, {}x{}, {} bytes)",
                                rel,
                                info.mime_type,
                                info.width,
                                info.height,
                                info.byte_len
                            )),
                            Content::image_base64(data, info.mime_type),
                        ],
                        is_error: false,
                    })
                }
            },
        );
    }
    // glob
    {
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "glob",
            "Find files, not directories, whose paths match a glob pattern, including hidden and ignored files. Returns up to 100 paths in modification-time order; a larger result is sampled and reports where the complete list was saved.",
            object_schema(
                json!({
                    "pattern": {"type": "string", "description": "Glob pattern to match file paths against (e.g. \"**/*.ts\", \"src/**/*.test.js\"). A pattern with no \"/\" matches the basename at any depth."},
                    "path": {"type": "string", "description": "Directory to search in. Defaults to the session workspace; a relative path resolves against it."}
                }),
                &["pattern"],
            ),
            move |args| {
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let pattern = req_str(&args, "pattern")?;
                    let start = ws.resolve(opt_str(&args, "path").unwrap_or("."))?;
                    let builders = compile_glob(pattern)?;
                    let regexes: Vec<regex::Regex> = builders
                        .into_iter()
                        .filter_map(|b| b.build().ok())
                        .collect();
                    if regexes.is_empty() {
                        bail!("invalid glob pattern `{pattern}`");
                    }
                    let mut files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
                    if start.is_file() {
                        let rel = ws.relative(&start);
                        if regexes.iter().any(|re| re.is_match(&rel)) {
                            let mt = std::fs::metadata(&start).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                            files.push((start.clone(), mt));
                        }
                    } else {
                        let mut stack = vec![start.clone()];
                        let mut visited = 0usize;
                        while let Some(dir) = stack.pop() {
                            visited += 1;
                            if visited > 20_000 || files.len() > 200_000 {
                                break;
                            }
                            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                            for entry in rd.flatten() {
                                let name = entry.file_name().to_string_lossy().to_string();
                                let path = entry.path();
                                let Ok(ft) = entry.file_type() else { continue };
                                if ft.is_symlink() {
                                    continue;
                                }
                                if ft.is_dir() {
                                    // Hidden directories (except .git) are searched; .git is skipped.
                                    if name != ".git" {
                                        stack.push(path);
                                    }
                                } else if ft.is_file() {
                                    let rel = ws.relative(&path);
                                    if regexes.iter().any(|re| re.is_match(&rel)) {
                                        let mt = entry.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                                        files.push((path, mt));
                                    }
                                }
                            }
                        }
                    }
                    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                    let total = files.len();
                    if total == 0 {
                        return Ok(CallToolResult::text(format!("No files matched `{pattern}`")));
                    }
                    let capped = total > GLOB_LIMIT;
                    // Sample across the sorted list: take every Nth file so top-level
                    // variety is represented, preserving mtime order.
                    let selected: Vec<&PathBuf> = if capped {
                        let step = (total as f64 / GLOB_LIMIT as f64).ceil().max(1.0) as usize;
                        files.iter().step_by(step).take(GLOB_LIMIT).map(|(p, _)| p).collect()
                    } else {
                        files.iter().map(|(p, _)| p).collect()
                    };
                    let mut out = selected
                        .iter()
                        .map(|p| {
                            let rel = ws.relative(p);
                            if rel.is_empty() { p.display().to_string() } else { rel }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if capped {
                        let spill_dir = data_dir.join("spill");
                        let _ = std::fs::create_dir_all(&spill_dir);
                        let entry = spill_dir.join(format!("glob-{}.txt", uuid::Uuid::new_v4()));
                        let full = files
                            .iter()
                            .map(|(p, _)| {
                                let rel = ws.relative(p);
                                if rel.is_empty() { p.display().to_string() } else { rel }
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        let note = match std::fs::write(&entry, full) {
                            Ok(()) => format!("\n\n[matched {total} files; showing {} sampled. Complete list saved to {}]", out.lines().count(), entry.display()),
                            Err(_) => format!("\n\n[matched {total} files; showing {} sampled]", out.lines().count()),
                        };
                        out.push_str(&note);
                    }
                    Ok(CallToolResult::text(out))
                }
            },
        );
    }
    // apply_patch
    {
        let ws = workspace.clone();
        registry.register_fn(
            "apply_patch",
            "Create, update, delete, or move UTF-8 text files with one patch; prefer it over multiple edit calls when a change spans several files or separated regions. Patch text starts with `*** Begin Patch` and ends with `*** End Patch`. Use `*** Add File: path` with + lines; `*** Update File: path`, optionally followed by `*** Move to: path`, with @@ or @@ context and space-prefixed context, + added, or - removed lines; `*** End of File` anchors the last hunk to the file end. Use `*** Delete File: path` to delete.",
            object_schema(
                json!({
                    "input": {"type": "string", "description": "Patch text: start with *** Begin Patch and end with *** End Patch."}
                }),
                &["input"],
            ),
            move |args| {
                let ws = ws.clone();
                async move { apply_patch_common(&ws, req_str(&args, "input")?) }
            },
        );
    }
    // str_replace_editor
    {
        let ws = workspace.clone();
        registry.register_fn(
            "str_replace_editor",
            "Custom editing tool for viewing, creating and editing files. Commands: `view` (file or directory, cat -n line numbers), `create` (new file with `file_text`), `str_replace` (replace exactly one occurrence of `old_str` with `new_str`), `insert` (insert `new_str` after line `insert_line`).",
            object_schema(
                json!({
                    "command": {"type": "string", "enum": ["view", "create", "str_replace", "insert"], "description": "The command to run."},
                    "path": {"type": "string", "description": "Path to file or directory in the workspace."},
                    "file_text": {"type": ["string", "null"], "description": "Required for `create`: content of the file."},
                    "insert_line": {"type": ["integer", "null"], "description": "Required for `insert`: new_str is inserted after this line."},
                    "old_str": {"type": ["string", "null"], "description": "Required for `str_replace`: exact text to replace (must be unique)."},
                    "new_str": {"type": ["string", "null"], "description": "For `str_replace`: replacement text (empty deletes); required for `insert`."},
                    "view_range": {"type": ["array", "null"], "items": {"type": "integer"}, "description": "Optional [start_line, end_line] for `view` (1-based, end -1 means EOF)."}
                }),
                &["command", "path"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let command = req_str(&args, "command")?;
                    let path_arg = req_str(&args, "path")?;
                    let path = ws.resolve(path_arg)?;
                    match command {
                        "view" => {
                            let range = args.get("view_range").and_then(Value::as_array).and_then(|a| {
                                let s = a.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                                if s == 0 {
                                    return None;
                                }
                                let e = a.get(1).and_then(Value::as_i64).map(|v| if v < 0 { usize::MAX } else { v as usize });
                                Some((s, e))
                            });
                            let text = editor_view(&ws, &path, range)?;
                            Ok(CallToolResult::text(text))
                        }
                        "create" => {
                            if path.exists() {
                                bail!("{} already exists; use `write` or `str_replace` instead", ws.relative(&path));
                            }
                            let content = req_str(&args, "file_text")?.to_string();
                            if let Some(parent) = path.parent() {
                                std::fs::create_dir_all(parent)?;
                            }
                            std::fs::write(&path, &content)?;
                            Ok(CallToolResult::text(format!("Created {} ({} bytes)", ws.relative(&path), content.len())))
                        }
                        "str_replace" => {
                            let old = req_str(&args, "old_str")?;
                            if old.is_empty() {
                                bail!("old_str must not be empty");
                            }
                            let new = opt_str(&args, "new_str").unwrap_or("");
                            let content = std::fs::read_to_string(&path).with_context(|| format!("reading {}", ws.relative(&path)))?;
                            let count = content.matches(old).count();
                            if count != 1 {
                                bail!("old_str must match exactly once in {} (matched {count} times)", ws.relative(&path));
                            }
                            let updated = content.replacen(old, new, 1);
                            std::fs::write(&path, updated)?;
                            Ok(CallToolResult::text(format!("Edited {}: replaced 1 occurrence", ws.relative(&path))))
                        }
                        "insert" => {
                            let insert_line = opt_u64(&args, "insert_line")?.ok_or_else(|| anyhow!("`insert_line` is required for insert"))? as usize;
                            let new = req_str(&args, "new_str")?;
                            let content = std::fs::read_to_string(&path).with_context(|| format!("reading {}", ws.relative(&path)))?;
                            let trailing = content.ends_with('\n');
                            let mut lines: Vec<&str> = content.lines().collect();
                            if insert_line > lines.len() {
                                bail!("insert_line {insert_line} exceeds file length {} lines", lines.len());
                            }
                            let new_lines: Vec<&str> = new.lines().collect();
                            lines.splice(insert_line..insert_line, new_lines);
                            let mut out = lines.join("\n");
                            if trailing || !content.is_empty() {
                                out.push('\n');
                            }
                            std::fs::write(&path, out)?;
                            Ok(CallToolResult::text(format!("Inserted {} line(s) after line {insert_line} in {}", new.lines().count(), ws.relative(&path))))
                        }
                        other => bail!("unknown command `{other}` (use view, create, str_replace, insert)"),
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    fn setup(dir: &Path) -> (Arc<Workspace>, ToolRegistry) {
        let ws = Arc::new(Workspace::new(dir).unwrap());
        let reg = ToolRegistry::new();
        register(&reg, ws.clone(), dir.join("data"));
        (ws, reg)
    }

    fn encode_test_image(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgba([
                (x % 251) as u8,
                (y % 241) as u8,
                90,
                if (x + y) % 2 == 0 { 255 } else { 64 },
            ]);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, format)
            .expect("test image encoding");
        out.into_inner()
    }

    #[tokio::test]
    async fn read_write_edit_and_editor() {
        let dir = tempdir().unwrap();
        let (ws, reg) = setup(dir.path());
        let w = reg
            .call(
                "write",
                json!({"file_path": "a.txt", "content": "one\ntwo\nthree\n"}),
            )
            .await
            .unwrap();
        assert!(!w.is_error, "{}", w.joined_text());
        let r = reg
            .call(
                "read",
                json!({"file_path": "a.txt", "offset": 2, "limit": 1}),
            )
            .await
            .unwrap();
        assert!(
            r.joined_text().contains("     2\ttwo"),
            "{}",
            r.joined_text()
        );
        let e = reg
            .call(
                "edit",
                json!({"file_path": "a.txt", "old_string": "two", "new_string": "TWO"}),
            )
            .await
            .unwrap();
        assert!(!e.is_error, "{}", e.joined_text());
        let dup = reg
            .call(
                "edit",
                json!({"file_path": "a.txt", "old_string": "e", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert!(dup.is_error);

        // str_replace_editor create/insert/str_replace/view
        let c = reg
            .call(
                "str_replace_editor",
                json!({"command": "create", "path": "b.txt", "file_text": "alpha\nbeta\n"}),
            )
            .await
            .unwrap();
        assert!(!c.is_error, "{}", c.joined_text());
        let again = reg
            .call(
                "str_replace_editor",
                json!({"command": "create", "path": "b.txt", "file_text": "x"}),
            )
            .await
            .unwrap();
        assert!(again.is_error);
        let ins = reg.call("str_replace_editor", json!({"command": "insert", "path": "b.txt", "insert_line": 1, "new_str": "middle"})).await.unwrap();
        assert!(!ins.is_error, "{}", ins.joined_text());
        assert_eq!(
            std::fs::read_to_string(ws.root().join("b.txt")).unwrap(),
            "alpha\nmiddle\nbeta\n"
        );
        let sr = reg.call("str_replace_editor", json!({"command": "str_replace", "path": "b.txt", "old_str": "middle", "new_str": "MIDDLE", "insert_line": null})).await.unwrap();
        assert!(!sr.is_error, "{}", sr.joined_text());
        let del = reg
            .call(
                "str_replace_editor",
                json!({"command": "str_replace", "path": "b.txt", "old_str": "MIDDLE\n"}),
            )
            .await
            .unwrap();
        assert!(!del.is_error, "{}", del.joined_text());
        assert_eq!(
            std::fs::read_to_string(ws.root().join("b.txt")).unwrap(),
            "alpha\nbeta\n"
        );
        let v = reg
            .call(
                "str_replace_editor",
                json!({"command": "view", "path": "b.txt"}),
            )
            .await
            .unwrap();
        assert!(v.joined_text().contains("     1\talpha"));
        let vdir = reg
            .call(
                "str_replace_editor",
                json!({"command": "view", "path": "."}),
            )
            .await
            .unwrap();
        assert!(vdir.joined_text().contains("a.txt"));
    }

    #[tokio::test]
    async fn glob_search_and_read_image() {
        let dir = tempdir().unwrap();
        let (ws, reg) = setup(dir.path());
        std::fs::create_dir_all(ws.root().join("src/deep")).unwrap();
        std::fs::write(ws.root().join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(ws.root().join("src/deep/b.rs"), "fn b() {}\n").unwrap();
        std::fs::write(ws.root().join("root.rs"), "fn r() {}\n").unwrap();
        std::fs::write(ws.root().join(".hidden.ts"), "hidden").unwrap();
        let g = reg.call("glob", json!({"pattern": "*.rs"})).await.unwrap();
        let text = g.joined_text();
        assert!(
            text.contains("root.rs") && text.contains("src/a.rs") && text.contains("src/deep/b.rs"),
            "{text}"
        );
        let g2 = reg
            .call("glob", json!({"pattern": "**/*.rs", "path": "src"}))
            .await
            .unwrap();
        assert!(g2.joined_text().contains("a.rs"));
        let gh = reg.call("glob", json!({"pattern": "*.ts"})).await.unwrap();
        assert!(
            gh.joined_text().contains(".hidden.ts"),
            "{}",
            gh.joined_text()
        );
        let gb = reg
            .call("glob", json!({"pattern": "*.{rs,ts}"}))
            .await
            .unwrap();
        assert!(gb.joined_text().contains(".hidden.ts") && gb.joined_text().contains("root.rs"));

        // Valid complete 1x1 transparent PNG
        let png = encode_test_image(image::ImageFormat::Png, 1, 1);
        std::fs::write(ws.root().join("pixel.png"), &png).unwrap();
        let img = reg
            .call("read_image", json!({"file_path": "pixel.png"}))
            .await
            .unwrap();
        assert!(!img.is_error, "{}", img.joined_text());
        assert!(img.joined_text().contains("1x1"), "{}", img.joined_text());
        assert!(img
            .content
            .iter()
            .any(|c| matches!(c, Content::Image { mime_type, .. } if mime_type == "image/png")));
        let bad = reg.call("read_image", json!({"file_path": "a.txt"})).await;
        assert!(bad.is_err() || bad.unwrap().is_error);
    }

    #[tokio::test]
    async fn read_image_validates_formats_dimensions_and_memory_limits() {
        let dir = tempdir().unwrap();
        let (ws, reg) = setup(dir.path());

        // Extensions are never trusted: text named .png must be rejected.
        std::fs::write(ws.root().join("fake.png"), "not an image").unwrap();
        let fake = match reg
            .call("read_image", json!({"file_path": "fake.png"}))
            .await
        {
            Err(e) => format!("{e:#}"),
            Ok(r) => r.joined_text(),
        };
        assert!(fake.contains("IMAGE_UNSUPPORTED_FORMAT"), "{fake}");

        // Valid complete GIF, JPEG and WebP files report real dimensions.
        for (name, fmt, w, h, mime) in [
            ("tiny.gif", image::ImageFormat::Gif, 7u32, 5u32, "image/gif"),
            ("tiny.jpg", image::ImageFormat::Jpeg, 3, 2, "image/jpeg"),
            ("tiny.webp", image::ImageFormat::WebP, 10, 20, "image/webp"),
        ] {
            let bytes = encode_test_image(fmt, w, h);
            std::fs::write(ws.root().join(name), &bytes).unwrap();
            let result = reg
                .call("read_image", json!({"file_path": name}))
                .await
                .unwrap();
            assert!(!result.is_error, "{}: {}", name, result.joined_text());
            assert!(
                result.joined_text().contains(&format!("{w}x{h}")),
                "{name}: {}",
                result.joined_text()
            );
            assert!(result
                .content
                .iter()
                .any(|c| matches!(c, Content::Image { mime_type, .. } if mime_type == mime)));
        }

        // A valid PNG truncated after IHDR (the IMG-02 regression) is rejected
        // with the structured IMAGE_TRUNCATED error and no image content block.
        let valid_png = encode_test_image(image::ImageFormat::Png, 16, 16);
        std::fs::write(ws.root().join("valid.png"), &valid_png).unwrap();
        let accepted = reg
            .call("read_image", json!({"file_path": "valid.png"}))
            .await
            .unwrap();
        assert!(!accepted.is_error, "{}", accepted.joined_text());
        assert!(accepted
            .content
            .iter()
            .any(|c| matches!(c, Content::Image { .. })));

        std::fs::write(ws.root().join("truncated.png"), &valid_png[..33]).unwrap();
        let truncated = match reg
            .call("read_image", json!({"file_path": "truncated.png"}))
            .await
        {
            Err(e) => format!("{e:#}"),
            Ok(r) => {
                assert!(r.is_error, "truncated image returned success");
                assert!(!r.content.iter().any(|c| matches!(c, Content::Image { .. })));
                r.joined_text()
            }
        };
        assert!(truncated.contains("IMAGE_TRUNCATED"), "{truncated}");

        // A PNG claiming 20k x 20k dimensions is rejected before decoding.
        let mut huge_dims = valid_png.clone();
        huge_dims[16..20].copy_from_slice(&20000u32.to_be_bytes());
        huge_dims[20..24].copy_from_slice(&20000u32.to_be_bytes());
        std::fs::write(ws.root().join("huge-dims.png"), &huge_dims).unwrap();
        let err = match reg
            .call("read_image", json!({"file_path": "huge-dims.png"}))
            .await
        {
            Err(e) => format!("{e:#}"),
            Ok(r) => r.joined_text(),
        };
        assert!(err.contains("IMAGE_DIMENSIONS_EXCEEDED"), "{err}");

        // 10000 x 10000 = 100M pixels exceeds the decoded-memory guard.
        let mut huge_memory = valid_png.clone();
        huge_memory[16..20].copy_from_slice(&10000u32.to_be_bytes());
        huge_memory[20..24].copy_from_slice(&10000u32.to_be_bytes());
        std::fs::write(ws.root().join("huge-memory.png"), &huge_memory).unwrap();
        let err = match reg
            .call("read_image", json!({"file_path": "huge-memory.png"}))
            .await
        {
            Err(e) => format!("{e:#}"),
            Ok(r) => r.joined_text(),
        };
        assert!(err.contains("IMAGE_MEMORY_LIMIT"), "{err}");
    }

    async fn read_image_error_text(reg: &ToolRegistry, path: &str) -> (bool, String, bool) {
        match reg.call("read_image", json!({"file_path": path})).await {
            Err(e) => (true, format!("{e:#}"), false),
            Ok(r) => {
                let has_image = r.content.iter().any(|c| matches!(c, Content::Image { .. }));
                (r.is_error, r.joined_text(), has_image)
            }
        }
    }

    #[tokio::test]
    async fn read_image_unicode_paths_structured_errors_recovery_and_cancellation() {
        let dir = tempdir().unwrap();
        let (ws, reg) = setup(dir.path());
        let valid = encode_test_image(image::ImageFormat::Png, 16, 16);

        std::fs::create_dir_all(ws.root().join("dir with spaces")).unwrap();
        let unicode_path = "dir with spaces/图像 ✓.png";
        std::fs::write(ws.root().join(unicode_path), &valid).unwrap();
        let ok = reg
            .call("read_image", json!({"file_path": unicode_path}))
            .await
            .unwrap();
        assert!(!ok.is_error, "{}", ok.joined_text());
        assert!(ok.joined_text().contains("16x16"), "{}", ok.joined_text());
        assert!(ok
            .content
            .iter()
            .any(|c| matches!(c, Content::Image { .. })));

        // Empty file.
        std::fs::write(ws.root().join("empty.png"), b"").unwrap();
        let (is_err, text, has_image) = read_image_error_text(&reg, "empty.png").await;
        assert!(
            is_err && !has_image && text.contains("IMAGE_EMPTY"),
            "{text}"
        );

        // Signature only.
        std::fs::write(ws.root().join("sig.png"), &valid[..8]).unwrap();
        let (is_err, text, has_image) = read_image_error_text(&reg, "sig.png").await;
        assert!(
            is_err && !has_image && text.contains("IMAGE_TRUNCATED"),
            "{text}"
        );

        // Truncated 33-byte PNG regression.
        std::fs::write(ws.root().join("truncated.png"), &valid[..33]).unwrap();
        let (is_err, text, has_image) = read_image_error_text(&reg, "truncated.png").await;
        assert!(
            is_err && !has_image && text.contains("IMAGE_TRUNCATED"),
            "{text}"
        );

        // Corrupted PNG (bad CRC in IHDR).
        let mut corrupted = valid.clone();
        corrupted[30] ^= 0xff;
        std::fs::write(ws.root().join("corrupted.png"), &corrupted).unwrap();
        let (is_err, text, has_image) = read_image_error_text(&reg, "corrupted.png").await;
        assert!(
            is_err && !has_image && text.contains("IMAGE_CORRUPTED"),
            "{text}"
        );

        // Unsupported content (even with an image extension).
        std::fs::write(ws.root().join("unsupported.png"), b"<svg></svg>").unwrap();
        let (is_err, text, has_image) = read_image_error_text(&reg, "unsupported.png").await;
        assert!(
            is_err && !has_image && text.contains("IMAGE_UNSUPPORTED_FORMAT"),
            "{text}"
        );

        // Missing file is actionable and non-fatal.
        let (is_err, text, has_image) = read_image_error_text(&reg, "missing.png").await;
        assert!(is_err && !has_image && !text.trim().is_empty(), "{text}");

        // Permission denied (skipped only when running as a user that can read 000).
        let denied = ws.root().join("denied.png");
        std::fs::write(&denied, &valid).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
            let readable = std::fs::read(&denied).is_ok();
            let (is_err, text, has_image) = read_image_error_text(&reg, "denied.png").await;
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o644)).unwrap();
            if !readable {
                assert!(
                    is_err && !has_image && text.to_ascii_lowercase().contains("permission"),
                    "{text}"
                );
            }
        }

        // Cancellation before/during processing returns a cancellation error.
        let cancel = Arc::new(AtomicBool::new(true));
        let cancelled = crate::image_validation::IMAGE_CANCEL_FLAG
            .scope(
                cancel,
                reg.call(
                    "read_image",
                    json!({"file_path": "dir with spaces/图像 ✓.png"}),
                ),
            )
            .await;
        let (is_err, text, has_image) = match cancelled {
            Err(e) => (true, format!("{e:#}"), false),
            Ok(r) => (
                r.is_error,
                r.joined_text(),
                r.content.iter().any(|c| matches!(c, Content::Image { .. })),
            ),
        };
        assert!(
            is_err && !has_image && text.contains("IMAGE_VALIDATION_CANCELLED"),
            "{text}"
        );

        // A rejected/cancelled request does not poison the next valid request.
        let ok_again = reg
            .call("read_image", json!({"file_path": unicode_path}))
            .await
            .unwrap();
        assert!(!ok_again.is_error, "{}", ok_again.joined_text());
        assert!(ok_again
            .content
            .iter()
            .any(|c| matches!(c, Content::Image { .. })));
    }

    #[tokio::test]
    async fn apply_patch_add_update_move_delete() {
        let dir = tempdir().unwrap();
        let (ws, reg) = setup(dir.path());
        let patch = "*** Begin Patch\n*** Add File: notes/todo.txt\n+first\n+second\n*** Update File: notes/todo.txt\n@@\n first\n-second\n+SECOND\n+third\n*** Add File: old.txt\n+move me\n*** Update File: old.txt\n*** Move to: new.txt\n@@\n-move me\n+moved\n*** Delete File: notes/todo.txt\n*** End Patch";
        let res = reg
            .call("apply_patch", json!({"input": patch}))
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.joined_text());
        assert!(!ws.root().join("notes/todo.txt").exists());
        assert!(!ws.root().join("old.txt").exists());
        assert_eq!(
            std::fs::read_to_string(ws.root().join("new.txt")).unwrap(),
            "moved\n"
        );

        // mismatched hunk is an error
        let bad = reg.call("apply_patch", json!({"input": "*** Begin Patch\n*** Update File: new.txt\n@@\n-nope\n+x\n*** End Patch"})).await.unwrap();
        assert!(bad.is_error);
    }
}
