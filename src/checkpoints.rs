//! Durable file checkpoints and selective rollback for CLI/REPL sessions.
//!
//! Before every managed turn (and on explicit `/checkpoint`) Harness captures
//! a bounded, binary-safe snapshot of workspace regular files. Auto checkpoints
//! also record the post-turn snapshot so rollback can detect conflicting manual
//! edits made after the turn. `/rollback` supports files-only, conversation-only
//! and combined recovery, creates a recovery point before restoring, previews
//! affected paths/conflicts and applies restorations with staged atomic writes
//! plus a durable restore journal. External side effects outside tracked
//! workspace files are intentionally outside rollback guarantees.
//!
//! File contents live once per session in `blobs/`, named by their SHA-256;
//! snapshots only name them. Checkpoints written by earlier versions carry the
//! contents inline and stay readable.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const MAX_SNAPSHOT_FILES: usize = 2000;
pub const MAX_SNAPSHOT_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_SNAPSHOT_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
/// Unreferenced contents are kept at least this long, so a snapshot another
/// process is still writing never loses a file it has just named.
const BLOB_GRACE: Duration = Duration::from_secs(60 * 60);
const SWEEP_INTERVAL: Duration = Duration::from_secs(10 * 60);
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "dist",
    "build",
    ".next",
    ".cache",
];
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One file version. Equality compares contents (by SHA-256) and mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "StoredEntry", into = "StoredEntry")]
pub struct FileEntry {
    sha256: String,
    pub mode: Option<u32>,
    body: Body,
}

#[derive(Debug, Clone)]
enum Body {
    Inline(Arc<[u8]>),
    /// Stored as `<dir>/<sha256>`.
    Blob(Arc<Path>),
}

impl PartialEq for FileEntry {
    fn eq(&self, other: &Self) -> bool {
        self.sha256 == other.sha256 && self.mode == other.mode
    }
}

impl Eq for FileEntry {}

#[derive(Serialize, Deserialize)]
struct StoredEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    /// Base64 contents, only in checkpoints written by earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
}

impl From<FileEntry> for StoredEntry {
    fn from(entry: FileEntry) -> Self {
        Self {
            sha256: Some(entry.sha256),
            data: None,
            mode: entry.mode,
        }
    }
}

impl TryFrom<StoredEntry> for FileEntry {
    type Error = anyhow::Error;

    fn try_from(stored: StoredEntry) -> Result<Self> {
        if let Some(data) = stored.data {
            let bytes = B64.decode(data).context("decoding checkpoint data")?;
            return Ok(encode_entry(&bytes, stored.mode));
        }
        let sha256 = stored.sha256.context("checkpoint entry has no contents")?;
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid checkpoint content id");
        }
        Ok(Self {
            sha256,
            mode: stored.mode,
            // The store that loads the checkpoint fills in its directory.
            body: Body::Blob(Path::new("").into()),
        })
    }
}

impl FileEntry {
    /// The recorded contents, verified against their hash.
    fn bytes(&self) -> Result<Arc<[u8]>> {
        match &self.body {
            Body::Inline(bytes) => Ok(bytes.clone()),
            Body::Blob(dir) => {
                let bytes = std::fs::read(dir.join(&self.sha256))
                    .context("recorded file contents are missing")?;
                if content_id(&bytes) != self.sha256 {
                    bail!("recorded file contents are damaged");
                }
                Ok(bytes.into())
            }
        }
    }
}

fn content_id(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

pub type Snapshot = BTreeMap<String, FileEntry>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: String,
    pub session_id: String,
    pub label: String,
    /// True for automatic pre-turn checkpoints; false for explicit `/checkpoint`.
    pub auto: bool,
    pub completed: bool,
    pub created_at: DateTime<Utc>,
    pub pre: Snapshot,
    /// Post-turn snapshot for auto checkpoints. Manual checkpoints have `None`
    /// and compare the live workspace against `pre` at restore time.
    #[serde(default)]
    pub post: Option<Snapshot>,
    /// Conversation messages at checkpoint creation (for conversation/combined recovery).
    #[serde(default)]
    pub messages: Vec<Value>,
    /// Committed turns that were part of the conversation. Absent in checkpoints
    /// written by earlier versions.
    #[serde(default)]
    pub turn_refs: Option<Vec<String>>,
    /// Workspace entries skipped by bounded snapshot limits.
    #[serde(default)]
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreAction {
    pub path: String,
    /// "restore" (write preimage) or "delete" (remove file created after checkpoint).
    pub kind: String,
    pub conflict: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestorePlan {
    pub checkpoint_id: String,
    pub actions: Vec<RestoreAction>,
    pub conflicts: usize,
    #[serde(default)]
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreSummary {
    pub restored: usize,
    pub deleted: usize,
    pub skipped_conflicts: usize,
}

pub struct CheckpointStore {
    root: PathBuf,
    /// Content ids of files read before, reused while their metadata is
    /// unchanged. Later snapshots then read only what the turn touched.
    #[cfg(unix)]
    known: Mutex<HashMap<PathBuf, (crate::sessions::FileStamp, String)>>,
}

fn set_user_only_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn set_user_only_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn write_private_atomic(path: &Path, body: impl AsRef<[u8]>) -> Result<()> {
    if let Some(parent) = path.parent() {
        set_user_only_dir(parent)?;
    }
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&tmp, body).with_context(|| format!("writing {}", tmp.display()))?;
    set_user_only_file(&tmp)?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming {}", path.display()))?;
    Ok(())
}

/// Delete partial checkpoint files whose writer (named in the file) is gone.
fn remove_interrupted_writes(root: &Path) {
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    for file in entries(root).flat_map(|session| entries(&session.path())) {
        let name = file.file_name();
        let writer = name
            .to_str()
            .and_then(|n| n.split_once(".json.tmp-"))
            .and_then(|(_, rest)| rest.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<i32>().ok())
            .filter(|pid| *pid > 0);
        if writer.is_some_and(process_is_gone) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(unix)]
fn process_is_gone(pid: i32) -> bool {
    // SAFETY: signal 0 only checks whether the process exists.
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn process_is_gone(_pid: i32) -> bool {
    false
}

fn sanitize_session(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "session".into()
    } else {
        trimmed.chars().take(96).collect()
    }
}

fn safe_rel_path(rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    if rel.trim().is_empty() || p.is_absolute() {
        bail!("invalid checkpoint path `{rel}`");
    }
    for comp in p.components() {
        match comp {
            std::path::Component::Normal(_) => {}
            _ => bail!("invalid checkpoint path `{rel}`"),
        }
    }
    Ok(p.to_path_buf())
}

fn encode_entry(bytes: &[u8], mode: Option<u32>) -> FileEntry {
    FileEntry {
        sha256: content_id(bytes),
        mode,
        body: Body::Inline(bytes.into()),
    }
}

fn read_file_entry(path: &Path, limit: u64) -> Result<FileEntry> {
    let meta =
        std::fs::metadata(path).with_context(|| format!("reading metadata {}", path.display()))?;
    if !meta.is_file() {
        bail!("not a regular file");
    }
    let len = meta.len();
    if len > limit {
        bail!("file is larger than snapshot limit ({len} > {limit})");
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() as u64 > limit {
        bail!("file grew larger than snapshot limit");
    }
    #[cfg(unix)]
    let mode: Option<u32> = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode: Option<u32> = None;
    Ok(encode_entry(&bytes, mode))
}

/// Capture regular files under `root` as a bounded snapshot. Symlinks and large
/// files are skipped and listed in the returned skipped vector.
pub fn capture_snapshot(root: &Path) -> Result<(Snapshot, Vec<String>)> {
    walk_workspace(root, |path| read_file_entry(path, MAX_SNAPSHOT_FILE_BYTES))
}

fn walk_workspace(
    root: &Path,
    mut read: impl FnMut(&Path) -> Result<FileEntry>,
) -> Result<(Snapshot, Vec<String>)> {
    let mut out = Snapshot::new();
    let mut skipped = Vec::new();
    let mut total: u64 = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 24 {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        // Push in reverse so traversal is deterministic and alphabetically ordered.
        for path in paths.into_iter().rev() {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() {
                skipped.push(format!("{rel} (symbolic link)"));
                continue;
            }
            if meta.is_dir() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if SKIP_DIRS.contains(&name) {
                        continue;
                    }
                }
                stack.push((path, depth + 1));
                continue;
            }
            if !meta.is_file() {
                skipped.push(format!("{rel} (special file)"));
                continue;
            }
            if out.len() >= MAX_SNAPSHOT_FILES {
                skipped.push(format!("{rel} (file-count limit)"));
                continue;
            }
            let len = meta.len();
            if len > MAX_SNAPSHOT_FILE_BYTES {
                skipped.push(format!("{rel} (too large: {len} bytes)"));
                continue;
            }
            if total.saturating_add(len) > MAX_SNAPSHOT_TOTAL_BYTES {
                skipped.push(format!("{rel} (total size limit)"));
                continue;
            }
            match read(&path) {
                Ok(entry) => {
                    total = total.saturating_add(len);
                    out.insert(rel, entry);
                }
                Err(e) => skipped.push(format!("{rel} ({e})")),
            }
        }
    }
    skipped.sort();
    skipped.dedup();
    Ok((out, skipped))
}

/// Reject a relative restore target whose existing parent path traverses a
/// symbolic link (or a non-directory), so a symlinked workspace subdirectory
/// cannot redirect staged writes/deletes outside the workspace.
fn ensure_safe_parent_chain(root: &Path, rel: &Path) -> Result<()> {
    let Some(parent) = rel.parent() else {
        return Ok(());
    };
    let mut current = root.to_path_buf();
    for component in parent.components() {
        let std::path::Component::Normal(part) = component else {
            bail!("invalid checkpoint path `{}`", rel.display());
        };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!(
                        "refusing to restore through symbolic link directory {}",
                        current.display()
                    );
                }
                if !meta.is_dir() {
                    bail!("restore parent {} is not a directory", current.display());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                bail!("cannot inspect restore parent {}: {e}", current.display());
            }
        }
    }
    Ok(())
}

fn read_current_entry(root: &Path, rel: &str) -> Result<Option<FileEntry>, String> {
    let rel_path = safe_rel_path(rel).map_err(|e| format!("{e}"))?;
    let abs = root.join(&rel_path);
    let meta = match std::fs::symlink_metadata(&abs) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect current file: {e}")),
    };
    if meta.file_type().is_symlink() {
        return Err("path is now a symbolic link".into());
    }
    if meta.is_dir() {
        return Err("path is now a directory".into());
    }
    if !meta.is_file() {
        return Err("path is no longer a regular file".into());
    }
    read_file_entry(&abs, MAX_SNAPSHOT_FILE_BYTES)
        .map(Some)
        .map_err(|e| format!("cannot read current file: {e}"))
}

impl CheckpointStore {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        let root = data_dir.join("checkpoints");
        set_user_only_dir(&root)?;
        remove_interrupted_writes(&root);
        Ok(Arc::new(Self {
            root,
            #[cfg(unix)]
            known: Mutex::default(),
        }))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn session_dir(&self, session_id: &str) -> PathBuf {
        self.root.join(sanitize_session(session_id))
    }

    fn checkpoint_path(&self, session_id: &str, id: &str) -> PathBuf {
        self.session_dir(session_id).join(format!("{id}.json"))
    }

    pub fn restore_journal_path(&self, session_id: &str, id: &str) -> PathBuf {
        self.session_dir(session_id)
            .join(format!("{id}.restore.json"))
    }

    fn blob_dir(&self, session_id: &str) -> PathBuf {
        self.session_dir(session_id).join("blobs")
    }

    /// Like [`capture_snapshot`], but stores contents as they are read instead
    /// of holding the workspace in memory.
    pub fn capture(&self, session_id: &str, root: &Path) -> Result<(Snapshot, Vec<String>)> {
        let dir: Arc<Path> = self.blob_dir(session_id).into();
        walk_workspace(root, |path| {
            #[cfg(unix)]
            let stamp = crate::sessions::FileStamp::read(path);
            #[cfg(unix)]
            if let Some(stamp) = &stamp {
                let known = self.known.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((_, id)) = known.get(path).filter(|(seen, _)| seen == stamp) {
                    if blob_is_kept(&dir.join(id), stamp.size()) {
                        return Ok(FileEntry {
                            sha256: id.clone(),
                            mode: Some(stamp.mode() & 0o777),
                            body: Body::Blob(dir.clone()),
                        });
                    }
                }
            }
            let mut entry = read_file_entry(path, MAX_SNAPSHOT_FILE_BYTES)?;
            self.store_blob(session_id, &entry)?;
            entry.body = Body::Blob(dir.clone());
            #[cfg(unix)]
            if let Some(stamp) = stamp {
                // A file written just now could change again without its
                // timestamps moving, so only settled files are remembered.
                if stamp.is_settled()
                    && crate::sessions::FileStamp::read(path).as_ref() == Some(&stamp)
                {
                    self.known
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(path.to_path_buf(), (stamp, entry.sha256.clone()));
                }
            }
            Ok(entry)
        })
    }

    fn store_blob(&self, session_id: &str, entry: &FileEntry) -> Result<()> {
        let Body::Inline(bytes) = &entry.body else {
            return Ok(());
        };
        let path = self.blob_dir(session_id).join(&entry.sha256);
        if blob_is_kept(&path, bytes.len() as u64) {
            return Ok(());
        }
        let dir = self.blob_dir(session_id);
        if !dir.is_dir() {
            set_user_only_dir(&self.session_dir(session_id))?;
            set_user_only_dir(&dir)?;
        }
        // Named so that `remove_interrupted_writes` recognizes leftovers.
        let tmp = self.session_dir(session_id).join(format!(
            "{}.json.tmp-{}-{}",
            entry.sha256,
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::write(&tmp, bytes)
            .and_then(|()| {
                let _ = set_user_only_file(&tmp);
                std::fs::rename(&tmp, &path)
            })
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
            .with_context(|| format!("writing {}", path.display()))
    }

    fn save(&self, cp: &Checkpoint) -> Result<()> {
        for entry in cp
            .pre
            .values()
            .chain(cp.post.iter().flatten().map(|(_, e)| e))
        {
            self.store_blob(&cp.session_id, entry)?;
        }
        write_private_atomic(
            &self.checkpoint_path(&cp.session_id, &cp.id),
            serde_json::to_vec(cp)?,
        )
    }

    fn read(&self, session_id: &str, path: &Path) -> Result<Checkpoint> {
        let mut cp: Checkpoint = serde_json::from_slice(&std::fs::read(path)?)?;
        let dir: Arc<Path> = self.blob_dir(session_id).into();
        for entry in cp
            .pre
            .values_mut()
            .chain(cp.post.iter_mut().flat_map(|post| post.values_mut()))
        {
            if matches!(entry.body, Body::Blob(_)) {
                entry.body = Body::Blob(dir.clone());
            }
        }
        Ok(cp)
    }

    /// Saved checkpoint files of a session, without opening them.
    fn files(&self, session_id: &str) -> Vec<PathBuf> {
        std::fs::read_dir(self.session_dir(session_id))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".json") && !n.ends_with(".restore.json"))
            })
            .collect()
    }

    pub fn create(
        &self,
        session_id: &str,
        label: &str,
        auto: bool,
        pre: Snapshot,
        skipped: Vec<String>,
        messages: Vec<Value>,
        turn_refs: Option<Vec<String>>,
    ) -> Result<Checkpoint> {
        let id = format!("cp-{}", &Uuid::new_v4().to_string()[..12]);
        let cp = Checkpoint {
            id,
            session_id: session_id.to_string(),
            label: label.trim().chars().take(120).collect(),
            auto,
            completed: false,
            created_at: Utc::now(),
            pre,
            post: None,
            messages,
            turn_refs,
            skipped,
        };
        self.save(&cp)?;
        let _ = self.prune(session_id, 60);
        Ok(cp)
    }

    pub fn finalize(&self, cp: &mut Checkpoint, post: Snapshot, completed: bool) -> Result<()> {
        cp.post = Some(post);
        cp.completed = completed;
        self.save(cp)
    }

    pub fn load(&self, session_id: &str, id: &str) -> Result<Checkpoint> {
        let path = self.checkpoint_path(session_id, id);
        self.read(session_id, &path)
            .with_context(|| format!("reading checkpoint {id} ({})", path.display()))
    }

    pub fn list(&self, session_id: &str) -> Vec<Checkpoint> {
        let mut out: Vec<Checkpoint> = self
            .files(session_id)
            .iter()
            .filter_map(|path| self.read(session_id, path).ok())
            .collect();
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    pub fn latest(&self, session_id: &str) -> Option<Checkpoint> {
        self.list(session_id).into_iter().next()
    }

    /// Keep the most recently written checkpoints.
    fn prune(&self, session_id: &str, keep: usize) -> Result<()> {
        let mut files = self.files(session_id);
        if files.len() <= keep {
            return Ok(());
        }
        files.sort_by_cached_key(|path| std::cmp::Reverse(modified(path)));
        for path in files.drain(keep..) {
            let _ = std::fs::remove_file(path);
        }
        let marker = self.session_dir(session_id).join(".swept");
        if modified(&marker).is_none_or(|at| is_older(at, SWEEP_INTERVAL)) {
            std::fs::write(&marker, "")?;
            self.sweep_blobs(session_id, BLOB_GRACE)?;
        }
        Ok(())
    }

    /// Delete contents no remaining checkpoint names. Nothing is deleted if any
    /// checkpoint cannot be read.
    fn sweep_blobs(&self, session_id: &str, grace: Duration) -> Result<()> {
        #[derive(Deserialize)]
        struct Names {
            pre: BTreeMap<String, Name>,
            post: Option<BTreeMap<String, Name>>,
        }
        #[derive(Deserialize)]
        struct Name {
            sha256: Option<String>,
        }
        let mut used = HashSet::new();
        for path in self.files(session_id) {
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                // Pruned by another process meanwhile.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let names: Names = serde_json::from_slice(&bytes)?;
            let entries = names.pre.into_values();
            used.extend(
                entries
                    .chain(names.post.into_iter().flat_map(BTreeMap::into_values))
                    .filter_map(|n| n.sha256),
            );
        }
        for blob in std::fs::read_dir(self.blob_dir(session_id))?.flatten() {
            let path = blob.path();
            if !blob.file_name().to_str().is_some_and(|n| used.contains(n))
                && modified(&path).is_some_and(|at| is_older(at, grace))
            {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(())
    }

    /// Any unfinished restore journal for this session (in_progress or partial).
    pub fn pending_restore(&self, session_id: &str) -> Option<Value> {
        let dir = self.session_dir(session_id);
        let rd = std::fs::read_dir(&dir).ok()?;
        for entry in rd.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.ends_with(".restore.json"))
                .unwrap_or(false)
            {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(mut value) = serde_json::from_str::<Value>(&text) {
                        if let Some(obj) = value.as_object_mut() {
                            obj.insert(
                                "journal".into(),
                                serde_json::Value::String(path.display().to_string()),
                            );
                        }
                        return Some(value);
                    }
                }
            }
        }
        None
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

fn is_older(at: SystemTime, age: Duration) -> bool {
    at.elapsed().is_ok_and(|elapsed| elapsed >= age)
}

/// True when complete contents are stored, renewing their grace period first.
fn blob_is_kept(path: &Path, size: u64) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if meta.len() != size {
        return false;
    }
    if meta.modified().is_ok_and(|at| is_older(at, BLOB_GRACE / 2)) {
        return std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now()))
            .is_ok();
    }
    true
}

fn rel_map_get<'a>(map: &'a Snapshot, key: &str) -> Option<&'a FileEntry> {
    map.get(key)
}

/// Plan a files-only rollback for `checkpoint` against the current workspace.
/// Auto checkpoints compare current state to the recorded postimage and flag
/// conflicts when the user edited files after the turn. Manual checkpoints
/// compare the live workspace to their preimage snapshot.
pub fn plan_restore(checkpoint: &Checkpoint, workspace_root: &Path) -> Result<RestorePlan> {
    let mut actions: Vec<RestoreAction> = Vec::new();
    let mut conflicts = 0usize;
    let mut skipped = Vec::new();
    match &checkpoint.post {
        Some(post) => {
            let mut keys: BTreeSet<String> = BTreeSet::new();
            for k in checkpoint.pre.keys() {
                keys.insert(k.clone());
            }
            for k in post.keys() {
                keys.insert(k.clone());
            }
            for key in keys {
                let pre = rel_map_get(&checkpoint.pre, &key);
                let expected = rel_map_get(post, &key);
                if pre == expected {
                    continue;
                }
                let current = match read_current_entry(workspace_root, &key) {
                    Ok(c) => c,
                    Err(reason) => {
                        conflicts += 1;
                        let kind = if pre.is_some() { "restore" } else { "delete" };
                        actions.push(RestoreAction {
                            path: key,
                            kind: kind.into(),
                            conflict: true,
                            reason: Some(reason),
                        });
                        continue;
                    }
                };
                if current.as_ref() == pre {
                    // Already matches the rollback target; no write needed.
                    continue;
                }
                let kind = if pre.is_some() { "restore" } else { "delete" };
                if current.as_ref() != expected {
                    conflicts += 1;
                    actions.push(RestoreAction {
                        path: key,
                        kind: kind.into(),
                        conflict: true,
                        reason: Some("file changed since the turn completed (manual edit or external change)".into()),
                    });
                } else {
                    actions.push(RestoreAction {
                        path: key,
                        kind: kind.into(),
                        conflict: false,
                        reason: None,
                    });
                }
            }
        }
        None => {
            let (now, mut now_skipped) = capture_snapshot(workspace_root)?;
            skipped.append(&mut now_skipped);
            let mut keys: BTreeSet<String> = BTreeSet::new();
            for k in checkpoint.pre.keys() {
                keys.insert(k.clone());
            }
            for k in now.keys() {
                keys.insert(k.clone());
            }
            for key in keys {
                let pre = rel_map_get(&checkpoint.pre, &key);
                let current = rel_map_get(&now, &key);
                if pre == current {
                    continue;
                }
                let kind = if pre.is_some() { "restore" } else { "delete" };
                actions.push(RestoreAction {
                    path: key,
                    kind: kind.into(),
                    conflict: false,
                    reason: None,
                });
            }
        }
    }
    actions.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(RestorePlan {
        checkpoint_id: checkpoint.id.clone(),
        actions,
        conflicts,
        skipped,
    })
}

fn write_journal(journal_path: &Path, value: &Value) {
    let body = serde_json::to_string_pretty(value).unwrap_or_default();
    let _ = write_private_atomic(journal_path, &body);
}

fn cleanup_temps(staged: &[(PathBuf, Option<PathBuf>, bool)]) {
    for (_, tmp, _) in staged {
        if let Some(tmp) = tmp {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_restore_inner(
    workspace_root: &Path,
    checkpoint: &Checkpoint,
    plan: &RestorePlan,
    force: bool,
    journal_path: Option<&Path>,
    fail_after_stage: Option<usize>,
    fail_after_rename: Option<usize>,
) -> Result<RestoreSummary> {
    if let Some(jp) = journal_path {
        if jp.exists() && !force {
            bail!(
                "a previous restore for checkpoint {} was interrupted (journal {}); inspect with `/rollback --preview` and rerun with `--force` to retry",
                checkpoint.id,
                jp.display()
            );
        }
    }
    let skipped_conflicts = plan.actions.iter().filter(|a| a.conflict).count();
    if skipped_conflicts > 0 && !force {
        bail!(
            "rollback has {} conflicting manual edit(s); preview the affected files and pass --force to overwrite them",
            skipped_conflicts
        );
    }
    let journal = |status: &str, error: Option<&str>, completed: usize| {
        if let Some(jp) = journal_path {
            write_journal(
                jp,
                &serde_json::json!({
                    "checkpoint_id": checkpoint.id,
                    "status": status,
                    "error": error,
                    "completed": completed,
                    "total": plan.actions.len(),
                    "actions": plan.actions,
                }),
            );
        }
    };
    journal("in_progress", None, 0);

    // Stage all writes in the destination directories before touching targets.
    // (target, temp, is_delete)
    let mut staged: Vec<(PathBuf, Option<PathBuf>, bool)> = Vec::new();
    let mut supplied = 0usize;
    for (idx, action) in plan.actions.iter().enumerate() {
        if action.conflict && !force {
            continue;
        }
        let rel = safe_rel_path(&action.path)?;
        if let Err(e) = ensure_safe_parent_chain(workspace_root, &rel) {
            cleanup_temps(&staged);
            journal("failed", Some(&format!("{e:#}")), 0);
            return Err(e);
        }
        let target = workspace_root.join(&rel);
        if action.kind == "delete" {
            staged.push((target, None, true));
            continue;
        }
        let Some(entry) = checkpoint.pre.get(&action.path) else {
            continue;
        };
        let bytes = match entry
            .bytes()
            .with_context(|| format!("cannot restore {}", action.path))
        {
            Ok(bytes) => bytes,
            Err(e) => {
                cleanup_temps(&staged);
                journal("failed", Some(&format!("{e:#}")), 0);
                return Err(e);
            }
        };
        let parent = target
            .parent()
            .ok_or_else(|| anyhow!("invalid target path {}", target.display()))?;
        if let Err(e) = std::fs::create_dir_all(parent) {
            cleanup_temps(&staged);
            journal("failed", Some(&format!("{e:#}")), 0);
            return Err(anyhow!("creating {}: {e}", parent.display()));
        }
        let tmp = parent.join(format!(
            ".ann-restore-{}-{}-{}.tmp",
            checkpoint.id,
            idx,
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let write_res: Result<()> = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .with_context(|| format!("staging {}", target.display()))?;
            file.write_all(&bytes)
                .with_context(|| format!("staging {}", target.display()))?;
            file.sync_all().ok();
            drop(file);
            #[cfg(unix)]
            if let Some(mode) = entry.mode {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
            }
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            cleanup_temps(&staged);
            journal("failed", Some(&format!("{e:#}")), 0);
            return Err(e);
        }
        staged.push((target, Some(tmp), false));
        supplied += 1;
        if fail_after_stage == Some(supplied) {
            cleanup_temps(&staged);
            journal("failed", Some("simulated staging failure after limit"), 0);
            return Err(anyhow!("simulated staging failure (workspace unchanged)"));
        }
    }

    // Commit phase: rename staged files, then apply deletions.
    let mut restored = 0usize;
    let mut deleted = 0usize;
    let mut committed = 0usize;
    for (idx, (target, tmp, is_delete)) in staged.iter().enumerate() {
        if *is_delete {
            match std::fs::remove_file(target) {
                Ok(()) => {
                    deleted += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    journal(
                        "partial",
                        Some(&format!("removing {}: {e}", target.display())),
                        committed,
                    );
                    return Err(anyhow!("removing {}: {e}", target.display()));
                }
            }
        } else if let Some(tmp) = tmp {
            if let Err(e) = std::fs::rename(tmp, target) {
                journal(
                    "partial",
                    Some(&format!("replacing {}: {e}", target.display())),
                    committed,
                );
                // Clean remaining unused staged files.
                for (_, rest_tmp, _) in staged.iter().skip(idx + 1) {
                    if let Some(rest_tmp) = rest_tmp {
                        let _ = std::fs::remove_file(rest_tmp);
                    }
                }
                return Err(anyhow!("replacing {}: {e}", target.display()));
            }
            restored += 1;
        }
        committed += 1;
        if fail_after_rename == Some(committed) {
            journal("partial", Some("simulated interrupted restore"), committed);
            return Err(anyhow!(
                "simulated interrupted restore after {committed} action(s)"
            ));
        }
    }
    if let Some(jp) = journal_path {
        let _ = std::fs::remove_file(jp);
    }
    Ok(RestoreSummary {
        restored,
        deleted,
        skipped_conflicts: if force { 0 } else { skipped_conflicts },
    })
}

/// Apply a previously previewed rollback plan. Staged writes are all prepared
/// before any target is replaced; conflicts require `force` to overwrite.
pub fn apply_restore(
    workspace_root: &Path,
    checkpoint: &Checkpoint,
    plan: &RestorePlan,
    force: bool,
    journal_path: Option<&Path>,
) -> Result<RestoreSummary> {
    apply_restore_inner(
        workspace_root,
        checkpoint,
        plan,
        force,
        journal_path,
        None,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_auto_checkpoint_restores_create_modify_delete_and_rename() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        std::fs::write(ws.join("keep.txt"), b"KEEP").unwrap();
        std::fs::write(ws.join("modify.txt"), b"ORIGINAL").unwrap();
        std::fs::write(ws.join("delete-me.txt"), b"DELETE ME").unwrap();
        std::fs::write(ws.join("old-name.txt"), b"OLD NAME").unwrap();
        std::fs::write(ws.join("sub/empty.txt"), b"").unwrap();
        std::fs::write(ws.join("binary.bin"), [0u8, 159, 146, 150, 255]).unwrap();

        let store = CheckpointStore::open(dir.path()).unwrap();
        let (pre, skipped) = capture_snapshot(&ws).unwrap();
        let messages = vec![serde_json::json!({"role": "user", "content": "edit"})];
        let mut cp = store
            .create(
                "ses-test",
                "turn 1",
                true,
                pre,
                skipped,
                messages.clone(),
                None,
            )
            .unwrap();

        // Simulated turn mutations: modify, delete, create, rename.
        std::fs::write(ws.join("modify.txt"), b"EXAMPLE").unwrap();
        std::fs::remove_file(ws.join("delete-me.txt")).unwrap();
        std::fs::write(ws.join("created.txt"), b"NEW FILE").unwrap();
        std::fs::rename(ws.join("old-name.txt"), ws.join("new-name.txt")).unwrap();
        let (post, _) = capture_snapshot(&ws).unwrap();
        store.finalize(&mut cp, post, true).unwrap();

        // Reopen from disk (restart) and plan a rollback.
        let store2 = CheckpointStore::open(dir.path()).unwrap();
        let loaded = store2.load("ses-test", &cp.id).unwrap();
        assert_eq!(loaded.messages, messages);
        let plan = plan_restore(&loaded, &ws).unwrap();
        assert_eq!(plan.conflicts, 0);
        let kinds: BTreeMap<_, _> = plan
            .actions
            .iter()
            .map(|a| (a.path.clone(), a.kind.clone()))
            .collect();
        assert_eq!(kinds.get("created.txt").map(String::as_str), Some("delete"));
        assert_eq!(
            kinds.get("new-name.txt").map(String::as_str),
            Some("delete")
        );
        assert_eq!(
            kinds.get("old-name.txt").map(String::as_str),
            Some("restore")
        );
        assert_eq!(kinds.get("modify.txt").map(String::as_str), Some("restore"));
        assert_eq!(
            kinds.get("delete-me.txt").map(String::as_str),
            Some("restore")
        );
        let journal = store2.restore_journal_path("ses-test", &cp.id);
        let summary = apply_restore(&ws, &loaded, &plan, false, Some(&journal)).unwrap();
        assert!(summary.restored >= 3 && summary.deleted >= 2);
        assert_eq!(std::fs::read(ws.join("modify.txt")).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(ws.join("keep.txt")).unwrap(), b"KEEP");
        assert_eq!(
            std::fs::read(ws.join("delete-me.txt")).unwrap(),
            b"DELETE ME"
        );
        assert_eq!(std::fs::read(ws.join("old-name.txt")).unwrap(), b"OLD NAME");
        assert!(!ws.join("created.txt").exists());
        assert!(!ws.join("new-name.txt").exists());
        assert_eq!(
            std::fs::read(ws.join("binary.bin")).unwrap(),
            vec![0u8, 159, 146, 150, 255]
        );
        assert_eq!(std::fs::read(ws.join("sub/empty.txt")).unwrap(), b"");
        assert!(!journal.exists());

        // Restoring again when already at preimage is a no-op.
        let plan2 = plan_restore(&loaded, &ws).unwrap();
        assert!(plan2.actions.is_empty(), "{:?}", plan2.actions);
    }

    #[test]
    fn conflicts_require_force_and_manual_checkpoints_restore_live_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), b"ONE").unwrap();
        let store = CheckpointStore::open(dir.path()).unwrap();
        let (pre, skipped) = capture_snapshot(&ws).unwrap();
        let mut cp = store
            .create(
                "s",
                "auto",
                true,
                pre.clone(),
                skipped.clone(),
                vec![],
                None,
            )
            .unwrap();
        std::fs::write(ws.join("a.txt"), b"TWO").unwrap();
        let (post, _) = capture_snapshot(&ws).unwrap();
        store.finalize(&mut cp, post, true).unwrap();
        // Manual edit after turn -> conflict, untouched without force.
        std::fs::write(ws.join("a.txt"), b"MANUAL").unwrap();
        let plan = plan_restore(&cp, &ws).unwrap();
        assert_eq!(plan.conflicts, 1);
        let journal = store.restore_journal_path("s", &cp.id);
        let err = apply_restore(&ws, &cp, &plan, false, Some(&journal)).unwrap_err();
        assert!(err.to_string().contains("conflicting"), "{err}");
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"MANUAL");
        let summary = apply_restore(&ws, &cp, &plan, true, Some(&journal)).unwrap();
        assert_eq!(summary.restored, 1);
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"ONE");

        // Manual checkpoint has no postimage: restores live differences,
        // including files created/deleted after the checkpoint.
        let manual = store
            .create("s", "manual", false, pre, vec![], vec![], None)
            .unwrap();
        assert!(manual.post.is_none());
        std::fs::write(ws.join("a.txt"), b"CHANGED").unwrap();
        std::fs::write(ws.join("new.txt"), b"NEW").unwrap();
        let (cur, _) = capture_snapshot(&ws).unwrap();
        assert!(manual.pre.contains_key("a.txt") && cur.contains_key("a.txt"));
        let plan = plan_restore(&manual, &ws).unwrap();
        assert_eq!(plan.conflicts, 0);
        let journal = store.restore_journal_path("s", &manual.id);
        apply_restore(&ws, &manual, &plan, false, Some(&journal)).unwrap();
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"ONE");
        assert!(!ws.join("new.txt").exists());
    }

    #[test]
    fn failed_staging_leaves_workspace_unchanged_and_interrupted_restore_is_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), b"OLD").unwrap();
        std::fs::write(ws.join("b.txt"), b"OLD-B").unwrap();
        let store = CheckpointStore::open(dir.path()).unwrap();
        let (pre, skipped) = capture_snapshot(&ws).unwrap();
        let mut cp = store
            .create("s2", "turn", true, pre, skipped, vec![], None)
            .unwrap();
        std::fs::write(ws.join("a.txt"), b"NEW-A").unwrap();
        std::fs::write(ws.join("b.txt"), b"NEW-B").unwrap();
        let (post, _) = capture_snapshot(&ws).unwrap();
        store.finalize(&mut cp, post, true).unwrap();
        let plan = plan_restore(&cp, &ws).unwrap();
        assert_eq!(plan.actions.len(), 2);
        let journal = store.restore_journal_path("s2", &cp.id);

        // Simulated failure while staging after one temp write: unchanged workspace.
        let err =
            apply_restore_inner(&ws, &cp, &plan, false, Some(&journal), Some(1), None).unwrap_err();
        assert!(err.to_string().contains("simulated staging"), "{err}");
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"NEW-A");
        assert_eq!(std::fs::read(ws.join("b.txt")).unwrap(), b"NEW-B");
        let j: Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
        assert_eq!(j["status"], "failed");

        // Simulated interruption after one committed action leaves a partial journal;
        // a forced retry finishes the restore and cleans up.
        let err =
            apply_restore_inner(&ws, &cp, &plan, true, Some(&journal), None, Some(1)).unwrap_err();
        assert!(err.to_string().contains("interrupted"), "{err}");
        let j: Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
        assert_eq!(j["status"], "partial");
        let blocked =
            apply_restore_inner(&ws, &cp, &plan, false, Some(&journal), None, None).unwrap_err();
        assert!(blocked.to_string().contains("interrupted"), "{blocked}");
        let retry_plan = plan_restore(&cp, &ws).unwrap();
        apply_restore_inner(&ws, &cp, &retry_plan, true, Some(&journal), None, None).unwrap();
        assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"OLD");
        assert_eq!(std::fs::read(ws.join("b.txt")).unwrap(), b"OLD-B");
        assert!(!journal.exists());
    }

    #[test]
    fn snapshot_skips_symlinks_and_preserves_mode_and_empty_files() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("empty.txt"), b"").unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"SECRET").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(ws.join("empty.txt"), std::fs::Permissions::from_mode(0o640))
                .unwrap();
            std::os::unix::fs::symlink(&outside, ws.join("link.txt")).unwrap();
        }
        let (snap, skipped) = capture_snapshot(&ws).unwrap();
        assert!(snap.contains_key("empty.txt"));
        assert!(
            !snap.contains_key("link.txt"),
            "symlinks must not be followed"
        );
        assert!(
            skipped.iter().any(|s| s.contains("link.txt")),
            "{skipped:?}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(snap["empty.txt"].mode, Some(0o640));
            // A checkpoint that names a path beneath a directory that has been
            // replaced by a symlink must refuse to write outside the workspace.
            let outside_dir = dir.path().join("outside-dir");
            std::fs::create_dir_all(&outside_dir).unwrap();
            let mut cp = Checkpoint {
                id: "cp-symlink-parent".into(),
                session_id: "s".into(),
                label: "parent".into(),
                auto: false,
                completed: false,
                created_at: Utc::now(),
                pre: Snapshot::new(),
                post: None,
                messages: vec![],
                turn_refs: None,
                skipped: vec![],
            };
            cp.pre.insert(
                "linked/escape.txt".into(),
                encode_entry(b"ESCAPE", Some(0o644)),
            );
            std::os::unix::fs::symlink(&outside_dir, ws.join("linked")).unwrap();
            let plan = plan_restore(&cp, &ws).unwrap();
            let guard_journal = dir.path().join("guard.restore.json");
            let err = apply_restore(&ws, &cp, &plan, false, Some(&guard_journal)).unwrap_err();
            assert!(err.to_string().contains("symbolic link"), "{err}");
            assert!(!outside_dir.join("escape.txt").exists());
            let mut cp = Checkpoint {
                id: "cp-mode".into(),
                session_id: "s".into(),
                label: "mode".into(),
                auto: true,
                completed: true,
                created_at: Utc::now(),
                pre: snap.clone(),
                post: Some(BTreeMap::new()),
                messages: vec![],
                turn_refs: None,
                skipped: vec![],
            };
            std::fs::write(ws.join("empty.txt"), b"changed").unwrap();
            let (post, _) = capture_snapshot(&ws).unwrap();
            cp.post = Some(post);
            let plan = plan_restore(&cp, &ws).unwrap();
            let journal = dir.path().join("mode.restore.json");
            apply_restore(&ws, &cp, &plan, false, Some(&journal)).unwrap();
            assert_eq!(std::fs::read(ws.join("empty.txt")).unwrap(), b"");
            assert_eq!(
                std::fs::metadata(ws.join("empty.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }
    }

    #[test]
    fn contents_are_stored_once_and_restored_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let big = "unchanged ".repeat(20_000);
        std::fs::write(ws.join("big.txt"), &big).unwrap();
        std::fs::write(ws.join("edit.txt"), "0").unwrap();
        let store = CheckpointStore::open(dir.path()).unwrap();
        let mut ids = Vec::new();
        for turn in 1..=5 {
            let (pre, skipped) = store.capture("s", &ws).unwrap();
            let mut cp = store
                .create("s", "turn", true, pre, skipped, vec![], None)
                .unwrap();
            // Same length, immediately after the snapshot.
            std::fs::write(ws.join("edit.txt"), turn.to_string()).unwrap();
            let (post, _) = store.capture("s", &ws).unwrap();
            assert_ne!(cp.pre["edit.txt"], post["edit.txt"]);
            store.finalize(&mut cp, post, true).unwrap();
            ids.push(cp.id);
        }
        let blobs = || std::fs::read_dir(store.blob_dir("s")).unwrap().count();
        assert_eq!(
            blobs(),
            7,
            "one large file and six versions of the small one"
        );
        assert!(
            store
                .checkpoint_path("s", &ids[0])
                .metadata()
                .unwrap()
                .len()
                < 2_000
        );

        // Nothing still named by a checkpoint is swept.
        store.sweep_blobs("s", Duration::ZERO).unwrap();
        assert_eq!(blobs(), 7);

        std::fs::remove_file(ws.join("big.txt")).unwrap();
        let reopened = CheckpointStore::open(dir.path()).unwrap();
        let cp = reopened.load("s", &ids[4]).unwrap();
        let plan = plan_restore(&cp, &ws).unwrap();
        apply_restore(&ws, &cp, &plan, true, None).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("edit.txt")).unwrap(), "4");

        store.prune("s", 1).unwrap();
        assert_eq!(store.list("s").len(), 1);
        store.sweep_blobs("s", BLOB_GRACE).unwrap();
        assert_eq!(blobs(), 7, "recent contents may belong to a running turn");
        store.sweep_blobs("s", Duration::ZERO).unwrap();
        assert_eq!(blobs(), 3);
        // Metadata remembered for a swept file must not hide that it is gone.
        std::fs::write(ws.join("big.txt"), &big).unwrap();
        let (snapshot, _) = store.capture("s", &ws).unwrap();
        assert_eq!(&*snapshot["big.txt"].bytes().unwrap(), big.as_bytes());
    }

    #[test]
    fn inline_checkpoints_load_and_damaged_contents_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "new").unwrap();
        std::fs::write(ws.join("same.txt"), "same").unwrap();
        let store = CheckpointStore::open(dir.path()).unwrap();
        let mode = capture_snapshot(&ws).unwrap().0["a.txt"].mode;
        let entry = |text: &str| serde_json::json!({"data": B64.encode(text), "mode": mode});
        let old = serde_json::json!({
            "id": "cp-old", "session_id": "s", "label": "turn", "auto": true,
            "completed": true, "created_at": Utc::now(),
            "pre": {"a.txt": entry("old"), "same.txt": entry("same")},
            "post": {"a.txt": entry("new"), "same.txt": entry("same")},
        });
        write_private_atomic(&store.checkpoint_path("s", "cp-old"), old.to_string()).unwrap();
        let cp = store.load("s", "cp-old").unwrap();
        let plan = plan_restore(&cp, &ws).unwrap();
        assert_eq!((plan.actions.len(), plan.conflicts), (1, 0));
        apply_restore(&ws, &cp, &plan, false, None).unwrap();
        assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "old");

        let (pre, _) = store.capture("s", &ws).unwrap();
        let cp = store
            .create("s", "manual", false, pre, vec![], vec![], None)
            .unwrap();
        for file in ["a.txt", "same.txt"] {
            std::fs::write(ws.join(file), "edited").unwrap();
        }
        std::fs::write(store.blob_dir("s").join(&cp.pre["same.txt"].sha256), "sXme").unwrap();
        let cp = store.load("s", &cp.id).unwrap();
        let plan = plan_restore(&cp, &ws).unwrap();
        let err = apply_restore(&ws, &cp, &plan, false, None).unwrap_err();
        assert!(format!("{err:#}").contains("damaged"), "{err:#}");
        for file in ["a.txt", "same.txt"] {
            assert_eq!(std::fs::read_to_string(ws.join(file)).unwrap(), "edited");
        }
        assert_eq!(
            std::fs::read_dir(&ws).unwrap().count(),
            2,
            "no staged files left"
        );
    }

    #[cfg(unix)]
    #[test]
    fn open_removes_partial_files_of_dead_writers_only() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("checkpoints/ses-a");
        std::fs::create_dir_all(&session).unwrap();
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let stale = session.join(format!("cp-1.json.tmp-{dead}-0"));
        let live = session.join(format!("cp-2.json.tmp-{}-0", std::process::id()));
        let saved = session.join("cp-3.json");
        for path in [&stale, &live, &saved] {
            std::fs::write(path, "{").unwrap();
        }
        CheckpointStore::open(dir.path()).unwrap();
        assert!(!stale.exists() && live.exists() && saved.exists());
    }
}
