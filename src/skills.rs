//! Skill discovery, catalog and `skill` tool, used by Harness.
//!
//! Skills are instruction bundles on disk: either a directory bundle
//! `<name>/SKILL.md` or a flat `<name>.md` file directly under a scanned root
//! (nested `**/SKILL.md` files are intentionally not discovered). Each file
//! starts with YAML frontmatter requiring `name` and `description` and may set
//! `whenToUse`, `metadata`, `disable-model-invocation` and `user-invocable`.
//!
//! Roots are scanned in priority order (lower rank wins duplicate names):
//! project `.harness/skills` (50), legacy project `.dsh/skills` (100),
//! `.agents/skills` (200), custom dirs (300), plugin-provided skills (250),
//! legacy user `~/.dsh/skills` (400), `~/.harness/skills` (450),
//! `~/.agents/skills` (500), bundled (600).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::home_dir;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, req_str, ToolRegistry};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillInvocationPolicy {
    pub model_invocable: bool,
    pub user_invocable: bool,
}

impl Default for SkillInvocationPolicy {
    fn default() -> Self {
        Self {
            model_invocable: true,
            user_invocable: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    pub invocation: SkillInvocationPolicy,
    pub source: String,
    pub provider: String,
    pub path: PathBuf,
    pub rank: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub summary: SkillSummary,
    /// Directory against which relative resource paths resolve.
    pub resource_base: PathBuf,
    /// Instruction body loaded from disk at load time.
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillsConfig {
    /// Additional local skill roots scanned at rank 300.
    pub custom_dirs: Vec<PathBuf>,
    /// Override for the user skills home (default `$HARNESS_SKILLS_HOME`,
    /// legacy `$DSH_HOME`, or `~/.harness`).
    #[serde(default, alias = "dsh_home")]
    pub skills_home: Option<PathBuf>,
    /// Override for the shared agents home (default `$DSH_AGENTS_HOME` or `~/.agents`).
    pub agents_home: Option<PathBuf>,
    /// Optional bundled skill root scanned at rank 600.
    pub bundled_dir: Option<PathBuf>,
    /// Maximum normalized description length in the model catalog (default 500).
    pub catalog_description_max_length: usize,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            custom_dirs: Vec::new(),
            skills_home: None,
            agents_home: None,
            bundled_dir: None,
            catalog_description_max_length: 500,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SkillRoot {
    pub rank: u32,
    pub source: String,
    pub path: PathBuf,
    /// Skip entries starting with `.` (used for the legacy user root to skip `.system`).
    pub skip_hidden: bool,
    pub exists: bool,
}

fn name_regex() -> Regex {
    Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").expect("valid skill-name regex")
}

pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name_regex().is_match(name)
}

/// Nearest ancestor containing `.git`, else `workspace_root` itself.
pub fn project_root(workspace_root: &Path) -> PathBuf {
    let mut cur = Some(workspace_root);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        cur = dir.parent();
    }
    workspace_root.to_path_buf()
}

/// Resolve the scanned skill roots for a workspace in rank order.
pub fn resolve_roots(workspace_root: &Path, cfg: &SkillsConfig) -> Vec<SkillRoot> {
    let project = project_root(workspace_root);
    let home = home_dir();
    let skills_home = cfg.skills_home.clone().unwrap_or_else(|| {
        std::env::var_os("HARNESS_SKILLS_HOME")
            .or_else(|| std::env::var_os("DSH_HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".dsh"))
    });
    let agents_home = cfg.agents_home.clone().unwrap_or_else(|| {
        std::env::var_os("HARNESS_AGENTS_HOME")
            .or_else(|| std::env::var_os("DSH_AGENTS_HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".agents"))
    });
    let mut roots = vec![
        SkillRoot {
            rank: 50,
            source: "project-harness".into(),
            path: project.join(".harness/skills"),
            skip_hidden: true,
            exists: false,
        },
        SkillRoot {
            rank: 100,
            source: "project-legacy".into(),
            path: project.join(".dsh/skills"),
            skip_hidden: true,
            exists: false,
        },
        SkillRoot {
            rank: 200,
            source: "project-agents".into(),
            path: project.join(".agents/skills"),
            skip_hidden: true,
            exists: false,
        },
    ];
    for dir in &cfg.custom_dirs {
        let path = if dir.is_absolute() {
            dir.clone()
        } else {
            workspace_root.join(dir)
        };
        roots.push(SkillRoot {
            rank: 300,
            source: "custom".into(),
            path,
            skip_hidden: true,
            exists: false,
        });
    }
    roots.push(SkillRoot {
        rank: 400,
        source: "user-legacy".into(),
        path: skills_home.join("skills"),
        skip_hidden: true,
        exists: false,
    });
    roots.push(SkillRoot {
        rank: 450,
        source: "user-harness".into(),
        path: home.join(".harness/skills"),
        skip_hidden: true,
        exists: false,
    });
    roots.push(SkillRoot {
        rank: 500,
        source: "user-agents".into(),
        path: agents_home.join("skills"),
        skip_hidden: true,
        exists: false,
    });
    if let Some(dir) = &cfg.bundled_dir {
        roots.push(SkillRoot {
            rank: 600,
            source: "bundled".into(),
            path: dir.clone(),
            skip_hidden: true,
            exists: false,
        });
    }
    for r in &mut roots {
        r.exists = r.path.is_dir();
    }
    roots
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        let inner = &v[1..v.len() - 1];
        if v.starts_with('"') {
            inner
                .replace("\\\"", "\"")
                .replace("\\n", "\n")
                .replace("\\\\", "\\")
        } else {
            inner.replace("''", "'")
        }
    } else {
        v.to_string()
    }
}

/// Split a markdown skill file into `(frontmatter_map, body)`.
pub fn parse_frontmatter(text: &str) -> Result<(BTreeMap<String, String>, String)> {
    #[derive(Clone, Copy, PartialEq)]
    enum BlockStyle {
        Folded,
        Literal,
    }

    fn fold_block(lines: &[String], style: BlockStyle) -> String {
        match style {
            BlockStyle::Literal => lines.join("\n").trim_end_matches('\n').to_string(),
            BlockStyle::Folded => {
                let mut out = String::new();
                for line in lines {
                    let t = line.trim();
                    if t.is_empty() {
                        out.push('\n');
                    } else {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push(' ');
                        }
                        out.push_str(t);
                    }
                }
                out.trim().to_string()
            }
        }
    }

    fn flush(
        map: &mut BTreeMap<String, String>,
        block: &mut Option<(String, BlockStyle, Vec<String>)>,
    ) {
        if let Some((key, style, lines)) = block.take() {
            let joined = if key == "metadata" {
                lines.join("\n")
            } else {
                fold_block(&lines, style)
            };
            map.insert(key, joined);
        }
    }

    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let normalized = text.replace("\r\n", "\n");
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    match raw_lines.first() {
        None => bail!("empty skill file"),
        Some(first) if first.trim() != "---" => {
            bail!("skill file must start with YAML frontmatter (`---`)")
        }
        _ => {}
    }
    let mut map = BTreeMap::new();
    let mut closed = false;
    let mut block: Option<(String, BlockStyle, Vec<String>)> = None;
    let mut body_start = 0usize;
    for (idx, line) in raw_lines.iter().enumerate().skip(1) {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            closed = true;
            body_start = idx + 1;
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // Indented line: belongs to the current key (metadata / block scalar).
            if let Some((key, _, lines)) = block.as_mut() {
                if key == "metadata" {
                    lines.push(trimmed.trim_start_matches("- ").to_string());
                } else {
                    lines.push(line.trim_start().to_string());
                }
            }
            continue;
        }
        if trimmed.is_empty() {
            if let Some((key, _, lines)) = block.as_mut() {
                if key != "metadata" && !lines.is_empty() {
                    lines.push(String::new());
                }
            }
            continue;
        }
        flush(&mut map, &mut block);
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let val = raw_val.trim();
        // YAML block scalar indicators: `>`, `>-`, `>+`, `|`, `|-`, `|+`, or empty.
        let block_style = match val.chars().next() {
            Some('>')
                if val[1..]
                    .chars()
                    .all(|c| c == '-' || c == '+' || c.is_ascii_digit()) =>
            {
                Some(BlockStyle::Folded)
            }
            Some('|')
                if val[1..]
                    .chars()
                    .all(|c| c == '-' || c == '+' || c.is_ascii_digit()) =>
            {
                Some(BlockStyle::Literal)
            }
            None => Some(BlockStyle::Folded),
            _ => None,
        };
        if let Some(style) = block_style {
            block = Some((key, style, Vec::new()));
        } else {
            map.insert(key, unquote(val));
        }
    }
    flush(&mut map, &mut block);
    if !closed {
        bail!("unterminated YAML frontmatter");
    }
    let body = if body_start < raw_lines.len() {
        raw_lines[body_start..]
            .join("\n")
            .trim_start_matches('\n')
            .to_string()
    } else {
        String::new()
    };
    Ok((map, body))
}

fn parse_metadata(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).ok();
    }
    let mut map = serde_json::Map::new();
    for line in trimmed.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = unquote(v);
            let value = if let Some(b) = parse_bool(&v) {
                json!(b)
            } else if let Ok(n) = v.parse::<i64>() {
                json!(n)
            } else {
                json!(v)
            };
            map.insert(k.to_string(), value);
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(Value::Object(map))
    }
}

pub(crate) fn parse_skill_file(
    path: &Path,
    rank: u32,
    source: &str,
    provider: &str,
) -> Result<Skill> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let (fm, body) = parse_frontmatter(&text)?;
    let name = fm
        .get("name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("skill frontmatter is missing `name`"))?;
    if !valid_skill_name(&name) {
        bail!("invalid skill name `{name}` (must be kebab-case)");
    }
    let description = fm
        .get("description")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("skill `{name}` is missing `description`"))?;
    let parse_flag = |key: &str, default: bool| -> Result<bool> {
        match fm.get(key).map(|v| parse_bool(v)) {
            None => Ok(default),
            Some(Some(v)) => Ok(v),
            Some(None) => bail!(
                "skill `{name}` has invalid boolean for `{key}`: {:?}",
                fm.get(key)
            ),
        }
    };
    let model_invocable = !parse_flag("disable-model-invocation", false)?;
    let user_invocable = parse_flag("user-invocable", true)?;
    let when_to_use = fm
        .get("whenToUse")
        .or_else(|| fm.get("when-to-use"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let metadata = fm.get("metadata").and_then(|raw| parse_metadata(raw));
    let resource_base = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    Ok(Skill {
        summary: SkillSummary {
            name,
            description,
            when_to_use,
            invocation: SkillInvocationPolicy {
                model_invocable,
                user_invocable,
            },
            source: source.to_string(),
            provider: provider.to_string(),
            path: path.to_path_buf(),
            rank,
            metadata,
        },
        resource_base,
        body: body.trim_end().to_string(),
    })
}

fn scan_root(root: &SkillRoot) -> Vec<Result<Skill>> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root.path) else {
        return out;
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if root.skip_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        // Follow symlinks explicitly so bundled/user-linked skill dirs work.
        let meta = if ft.is_symlink() {
            match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            }
        };
        if meta.is_dir() {
            let skill_file = path.join("SKILL.md");
            if skill_file.is_file() {
                out.push(parse_skill_file(
                    &skill_file,
                    root.rank,
                    &root.source,
                    "filesystem",
                ));
            }
        } else if meta.is_file() && name.ends_with(".md") {
            out.push(parse_skill_file(
                &path,
                root.rank,
                &root.source,
                "filesystem",
            ));
        }
    }
    out
}

/// Registry over filesystem roots plus runtime (plugin-contributed) skills.
pub struct SkillRegistry {
    workspace_root: PathBuf,
    config: SkillsConfig,
    runtime: RwLock<Vec<Skill>>,
    disabled: RwLock<BTreeSet<String>>,
    state_path: RwLock<Option<PathBuf>>,
}

impl SkillRegistry {
    pub fn new(workspace_root: &Path, config: SkillsConfig) -> Arc<Self> {
        Arc::new(Self {
            workspace_root: workspace_root.to_path_buf(),
            config,
            runtime: RwLock::new(Vec::new()),
            disabled: RwLock::new(BTreeSet::new()),
            state_path: RwLock::new(None),
        })
    }

    /// Create a skill registry whose enabled/disabled state persists in `path`.
    pub fn with_state(
        workspace_root: &Path,
        config: SkillsConfig,
        path: impl Into<PathBuf>,
    ) -> Arc<Self> {
        let registry = Self::new(workspace_root, config);
        let path = path.into();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                if let Some(items) = value.get("disabled").and_then(Value::as_array) {
                    let names: BTreeSet<String> = items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    *registry
                        .disabled
                        .write()
                        .expect("skill disabled state poisoned") = names;
                }
            }
        }
        *registry
            .state_path
            .write()
            .expect("skill state path poisoned") = Some(path);
        registry
    }

    pub fn state_path(&self) -> Option<PathBuf> {
        self.state_path
            .read()
            .expect("skill state path poisoned")
            .clone()
    }

    fn save_disabled(&self) -> Result<()> {
        let Some(path) = self.state_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let names: Vec<String> = self
            .disabled
            .read()
            .expect("skill disabled state poisoned")
            .iter()
            .cloned()
            .collect();
        let body = serde_json::to_string_pretty(&json!({ "disabled": names }))?;
        crate::task_state::write_text_atomic(&path, &body)
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        !self
            .disabled
            .read()
            .expect("skill disabled state poisoned")
            .contains(name)
    }

    pub fn disabled_names(&self) -> Vec<String> {
        self.disabled
            .read()
            .expect("skill disabled state poisoned")
            .iter()
            .cloned()
            .collect()
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        if !self.discover().iter().any(|s| s.summary.name == name) {
            bail!("skill \"{name}\" is unknown");
        }
        {
            let mut disabled = self
                .disabled
                .write()
                .expect("skill disabled state poisoned");
            if enabled {
                disabled.remove(name);
            } else {
                disabled.insert(name.to_string());
            }
        }
        self.save_disabled()
    }

    /// All discovered skills (including disabled ones) for management UIs.
    pub fn all_summaries(&self) -> Vec<SkillSummary> {
        self.discover().into_iter().map(|s| s.summary).collect()
    }

    /// Directory where new workspace skills are created by the UI/CLI.
    pub fn workspace_skills_dir(&self) -> PathBuf {
        project_root(&self.workspace_root).join(".harness/skills")
    }

    fn render_skill_markdown(
        name: &str,
        description: &str,
        when_to_use: Option<&str>,
        body: &str,
    ) -> Result<String> {
        if !valid_skill_name(name) {
            bail!(
                "invalid skill name \"{name}\" (use lowercase letters, digits and single hyphens)"
            );
        }
        if description.trim().is_empty() {
            bail!("skill description must not be empty");
        }
        let description = description.trim();
        let mut out = String::from("---\n");
        out.push_str(&format!("name: {name}\n"));
        out.push_str(&format!(
            "description: {}\n",
            serde_json::to_string(description)?
        ));
        if let Some(when) = when_to_use.map(str::trim).filter(|w| !w.is_empty()) {
            out.push_str(&format!("whenToUse: {}\n", serde_json::to_string(when)?));
        }
        out.push_str("---\n\n");
        out.push_str(body.trim());
        out.push('\n');
        Ok(out)
    }

    /// Create a new workspace skill under `<project>/.harness/skills/<name>/SKILL.md`.
    pub fn create_skill(
        &self,
        name: &str,
        description: &str,
        when_to_use: Option<&str>,
        body: &str,
    ) -> Result<PathBuf> {
        let name = name.trim();
        let path = self.workspace_skills_dir().join(name).join("SKILL.md");
        if path.exists() {
            bail!("skill \"{name}\" already exists at {}", path.display());
        }
        if self.discover().iter().any(|s| s.summary.name == name) {
            bail!("a skill named \"{name}\" is already discovered; edit or remove it first");
        }
        let content = Self::render_skill_markdown(name, description, when_to_use, body)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
        // Re-enable the new skill if a stale disabled entry existed.
        let _ = self.set_enabled(name, true);
        Ok(path)
    }

    /// Edit an existing workspace skill in place (plugin/bundled read-only skills are rejected).
    pub fn update_skill(
        &self,
        name: &str,
        description: &str,
        when_to_use: Option<&str>,
        body: &str,
    ) -> Result<PathBuf> {
        let skill = self
            .discover()
            .into_iter()
            .find(|s| s.summary.name == name)
            .ok_or_else(|| anyhow!("skill \"{name}\" is unknown"))?;
        if skill.summary.provider == "plugin" {
            bail!("plugin skill \"{name}\" is read-only; edit the plugin bundle instead");
        }
        let allowed = std::fs::canonicalize(&self.workspace_root)
            .map(|root| skill.summary.path.starts_with(&root))
            .unwrap_or(false);
        if !allowed {
            bail!("skill \"{name}\" is outside the workspace and cannot be edited here");
        }
        let content = Self::render_skill_markdown(name, description, when_to_use, body)?;
        std::fs::write(&skill.summary.path, content)
            .with_context(|| format!("writing {}", skill.summary.path.display()))?;
        Ok(skill.summary.path)
    }

    /// Delete a workspace skill file/directory. External and plugin skills are rejected.
    pub fn delete_skill(&self, name: &str) -> Result<()> {
        let skill = self
            .discover()
            .into_iter()
            .find(|s| s.summary.name == name)
            .ok_or_else(|| anyhow!("skill \"{name}\" is unknown"))?;
        if skill.summary.provider == "plugin" {
            bail!("plugin skill \"{name}\" is contributed by a plugin; remove or disable the plugin instead");
        }
        let root = std::fs::canonicalize(&self.workspace_root)
            .with_context(|| format!("canonicalizing {}", self.workspace_root.display()))?;
        let path = std::fs::canonicalize(&skill.summary.path)
            .unwrap_or_else(|_| skill.summary.path.clone());
        if !path.starts_with(&root) {
            bail!("skill \"{name}\" is outside the workspace and cannot be deleted here");
        }
        let skills_dir = root.join(".harness").join("skills");
        if let Some(parent) = path.parent() {
            if path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md")
                && parent != skills_dir
                && parent.starts_with(&skills_dir)
            {
                std::fs::remove_dir_all(parent)
                    .with_context(|| format!("removing {}", parent.display()))?;
            } else {
                std::fs::remove_file(&path)
                    .with_context(|| format!("removing {}", path.display()))?;
            }
        } else {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        self.disabled
            .write()
            .expect("skill disabled state poisoned")
            .remove(name);
        let _ = self.save_disabled();
        Ok(())
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn config(&self) -> &SkillsConfig {
        &self.config
    }

    /// Register or replace a runtime skill (contributed by an enabled plugin).
    pub fn register_runtime(&self, skill: Skill) {
        let mut runtime = self.runtime.write().expect("skill runtime poisoned");
        runtime.retain(|s| s.summary.name != skill.summary.name);
        runtime.push(skill);
    }

    pub fn set_runtime_skills(&self, skills: Vec<Skill>) {
        *self.runtime.write().expect("skill runtime poisoned") = skills;
    }

    pub fn clear_runtime(&self) {
        self.runtime
            .write()
            .expect("skill runtime poisoned")
            .clear();
    }

    /// Scan roots and merge runtime skills, resolving duplicate names by rank.
    pub fn discover(&self) -> Vec<Skill> {
        let roots = resolve_roots(&self.workspace_root, &self.config);
        let mut winners: BTreeMap<String, Skill> = BTreeMap::new();
        for root in roots.iter().filter(|r| r.exists) {
            for parsed in scan_root(root) {
                match parsed {
                    Ok(skill) => {
                        let name = skill.summary.name.clone();
                        match winners.get(&name) {
                            Some(existing) if existing.summary.rank <= skill.summary.rank => {}
                            _ => {
                                winners.insert(name, skill);
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(root = %root.path.display(), error = %err, "skipping invalid skill")
                    }
                }
            }
        }
        let runtime = self.runtime.read().expect("skill runtime poisoned").clone();
        for skill in runtime {
            let name = skill.summary.name.clone();
            match winners.get(&name) {
                Some(existing) if existing.summary.rank <= skill.summary.rank => {}
                _ => {
                    winners.insert(name, skill);
                }
            }
        }
        winners.into_values().collect()
    }

    pub fn summaries(&self) -> Vec<SkillSummary> {
        self.discover()
            .into_iter()
            .filter(|s| self.is_enabled(&s.summary.name))
            .map(|s| s.summary)
            .collect()
    }

    /// Load a skill by exact name regardless of its enabled state (editor UI).
    pub fn load_any(&self, name: &str) -> Result<Skill> {
        if !valid_skill_name(name) {
            bail!("invalid skill name \"{name}\"");
        }
        let Some(skill) = self.discover().into_iter().find(|s| s.summary.name == name) else {
            bail!("skill \"{name}\" is unknown or no longer available");
        };
        if skill.summary.provider == "plugin" {
            return Ok(skill);
        }
        let fresh = parse_skill_file(
            &skill.summary.path,
            skill.summary.rank,
            &skill.summary.source,
            &skill.summary.provider,
        )
        .with_context(|| format!("loading skill `{name}`"))?;
        if fresh.summary.name != name {
            bail!("skill \"{name}\" is unknown or no longer available");
        }
        Ok(fresh)
    }

    /// Load a skill by exact name, re-reading its body from disk. Disabled skills are rejected.
    pub fn load(&self, name: &str) -> Result<Skill> {
        if !valid_skill_name(name) {
            bail!("invalid skill name \"{name}\"");
        }
        if !self.is_enabled(name) {
            bail!("skill \"{name}\" is disabled; enable it with /skills or the Skills page");
        }
        self.load_any(name)
    }

    /// Render the model-facing catalog message, or `None` when no model-invocable
    /// skills exist.
    pub fn catalog_message(&self) -> Option<String> {
        let skills: Vec<Skill> = self
            .discover()
            .into_iter()
            .filter(|s| s.summary.invocation.model_invocable && self.is_enabled(&s.summary.name))
            .collect();
        if skills.is_empty() {
            return None;
        }
        let cap = self.config.catalog_description_max_length.max(3);
        let mut entries = String::new();
        for skill in &skills {
            let desc = normalize_description(&skill.summary.description, cap);
            entries.push_str(&format!("- `{}`: {}\n", skill.summary.name, desc));
        }
        Some(format!(
            "<system-reminder>\n\
             A skill is a reusable set of task-specific instructions. The following skills are available in this session:\n\n\
             <available_skills>\n{entries}</available_skills>\n\n\
             If the user names a skill, or the task clearly matches a skill's description, call the `skill` tool with the exact skill name before taking task actions. Load all applicable skills, then follow their full instructions. This catalog contains summaries only; do not infer or follow a skill's instructions until it has been loaded.\n\
             A user may also invoke a skill directly; its <skill_content> block then appears in this conversation. Follow it, and do not call the `skill` tool again for that skill.\n\
             </system-reminder>"
        ))
    }

    /// Scan a direct user message for whitespace-bounded `/name` tokens that
    /// name a user-invocable skill and return their rendered `<skill_content>`
    /// blocks (deepest/unique order preserved, once per skill).
    pub fn explicit_invocations(&self, user_input: &str) -> Vec<String> {
        let skills: Vec<Skill> = self
            .discover()
            .into_iter()
            .filter(|s| self.is_enabled(&s.summary.name))
            .collect();
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for raw in user_input.split_whitespace() {
            let Some(token) = raw.strip_prefix('/') else {
                continue;
            };
            let token =
                token.trim_end_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '!' | '?'));
            if !valid_skill_name(token) || seen.iter().any(|s| s == token) {
                continue;
            }
            let Some(skill) = skills
                .iter()
                .find(|s| s.summary.name == token && s.summary.invocation.user_invocable)
            else {
                continue;
            };
            seen.push(token.to_string());
            if let Ok(loaded) = self.load(token) {
                out.push(render_skill_content(&loaded, 0));
            } else {
                let _ = skill;
            }
        }
        out
    }
}

fn normalize_description(desc: &str, cap: usize) -> String {
    let collapsed = desc.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= cap {
        collapsed
    } else {
        let mut cut: String = collapsed.chars().take(cap.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Canonical `<skill_content>` rendering shared by the `skill` tool and
/// explicit `/name` user invocation.
pub fn render_skill_content(skill: &Skill, _depth: usize) -> String {
    let summary = &skill.summary;
    if summary.provider == "plugin" && skill.resource_base.as_os_str().is_empty() {
        return format!(
            "<skill_content name=\"{}\">\n<skill_resources>\nResources for this skill are managed by provider \"{}\".\nLoad referenced resources only as needed.\n</skill_resources>\n\n<skill_instructions>\n{}\n</skill_instructions>\n</skill_content>",
            escape_attr(&summary.name),
            summary.provider,
            skill.body.trim_end()
        );
    }
    format!(
        "<skill_content name=\"{}\">\n<skill_resources>\nBase directory for this skill: {}\nResolve relative paths mentioned by this skill against the base directory before using them. Load referenced resources only as needed.\n</skill_resources>\n\n<skill_instructions>\n{}\n</skill_instructions>\n</skill_content>",
        escape_attr(&summary.name),
        skill.resource_base.display(),
        skill.body.trim_end()
    )
}

/// Register `skill` (the model-facing loader) and `skills_list`.
pub fn register_tools(registry: &ToolRegistry, skills: Arc<SkillRegistry>) {
    {
        let skills = skills.clone();
        registry.register_fn(
            "skill",
            "Load the full instructions for a skill. Call it before acting on a task that names or clearly matches a skill in the session skill catalog.",
            object_schema(
                json!({
                    "name": {"type": "string", "description": "The exact skill name from the available skills list."}
                }),
                &["name"],
            ),
            move |args| {
                let skills = skills.clone();
                async move {
                    let name = req_str(&args, "name")?;
                    if !valid_skill_name(name) {
                        return Ok(CallToolResult::error(format!(
                            "Error: invalid arguments: invalid skill name \"{name}\""
                        )));
                    }
                    let all = skills.summaries();
                    let Some(summary) = all.iter().find(|s| s.name == name) else {
                        return Ok(CallToolResult::error(format!(
                            "Error: skill \"{name}\" is unknown or no longer available"
                        )));
                    };
                    if !summary.invocation.model_invocable {
                        return Ok(CallToolResult::error(format!(
                            "Error: skill \"{name}\" is not available for model invocation"
                        )));
                    }
                    match skills.load(name) {
                        Ok(skill) => Ok(CallToolResult::text(render_skill_content(&skill, 0))),
                        Err(err) => Ok(CallToolResult::error(format!("Error: {err:#}"))),
                    }
                }
            },
        );
    }

    registry.register_fn(
        "skills_list",
        "List discovered skills with name, description, invocation policy, source and priority rank. Use `skill` to load the full instructions for one.",
        object_schema(
            json!({
                "include_disabled": {"type": "boolean", "description": "Include skills where model invocation is disabled (default true)"},
                "user_only": {"type": "boolean", "description": "Only list user-invocable skills"}
            }),
            &[],
        ),
        move |args| {
            let skills = skills.clone();
            async move {
                let include_disabled = crate::tools::opt_bool(&args, "include_disabled")?.unwrap_or(true);
                let user_only = crate::tools::opt_bool(&args, "user_only")?.unwrap_or(false);
                let list: Vec<Value> = skills
                    .summaries()
                    .into_iter()
                    .filter(|s| include_disabled || s.invocation.model_invocable)
                    .filter(|s| !user_only || s.invocation.user_invocable)
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "description": s.description,
                            "when_to_use": s.when_to_use,
                            "model_invocable": s.invocation.model_invocable,
                            "user_invocable": s.invocation.user_invocable,
                            "source": s.source,
                            "provider": s.provider,
                            "path": s.path,
                            "rank": s.rank,
                        })
                    })
                    .collect();
                Ok(CallToolResult::json(&json!({ "skills": list })))
            }
        },
    );
}

/// Parse a user `/skill <name>` invocation helper for the CLI.
pub fn load_for_cli(skills: &SkillRegistry, name: &str) -> Result<String> {
    let name = name.trim();
    if !valid_skill_name(name) {
        bail!("invalid skill name `{name}` (must be kebab-case)");
    }
    let skill = skills.load(name)?;
    if !skill.summary.invocation.user_invocable {
        bail!("skill `{name}` is not user-invocable");
    }
    Ok(render_skill_content(&skill, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, dir: &str, name: &str, desc: &str, extra: &str, body: &str) {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n{extra}---\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn frontmatter_and_invocation_policy() {
        let (fm, body) = parse_frontmatter(
            "---\nname: my-skill\ndescription: \"Does things\"\nuser-invocable: no\n---\n# Body\n",
        )
        .unwrap();
        assert_eq!(fm.get("name").unwrap(), "my-skill");
        assert_eq!(fm.get("description").unwrap(), "Does things");
        assert_eq!(body, "# Body\n");
        for (raw, expected) in [
            ("true", true),
            ("FALSE", false),
            ("Yes", true),
            ("off", false),
            ("1", true),
            ("0", false),
        ] {
            assert_eq!(parse_bool(raw), Some(expected));
        }
        assert_eq!(parse_bool("maybe"), None);
    }

    #[test]
    fn frontmatter_block_scalars() {
        let (fm, body) = parse_frontmatter(
            "---\nname: folded\ndescription: >-\n  First line\n  second line.\n\n  Next paragraph.\nmetadata:\n  source: test\n---\nBody\n",
        )
        .unwrap();
        assert_eq!(
            fm.get("description").unwrap(),
            "First line second line.\nNext paragraph."
        );
        assert_eq!(fm.get("metadata").unwrap(), "source: test");
        assert_eq!(body, "Body\n");

        let (fm, _) =
            parse_frontmatter("---\nname: lit\ndescription: |-\n  line one\n  line two\n---\n")
                .unwrap();
        assert_eq!(fm.get("description").unwrap(), "line one\nline two");
    }

    #[test]
    fn discovery_priority_and_root_rules() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("repo");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("sub/dir")).unwrap();
        // project-legacy (100) beats project-agents (200), custom (300), user-legacy (400)
        let s = project.join(".dsh/skills");
        write_skill(&s, "alpha", "alpha", "from project dsh", "", "dsh body");
        let s2 = project.join(".agents/skills");
        write_skill(
            &s2,
            "alpha",
            "alpha",
            "from project agents",
            "",
            "agents body",
        );
        write_skill(
            &s2,
            "beta",
            "beta",
            "from agents",
            "disable-model-invocation: true\n",
            "beta body",
        );
        // flat skill file
        std::fs::write(
            s2.join("flat-skill.md"),
            "---\nname: flat-skill\ndescription: flat file\n---\nflat body\n",
        )
        .unwrap();
        // invalid name is skipped
        write_skill(&s2, "bad", "Bad_Name", "bad", "", "bad");
        // invalid boolean drops skill
        write_skill(
            &s2,
            "badbool",
            "badbool",
            "bad bool",
            "user-invocable: maybe\n",
            "bad",
        );
        // nested SKILL.md ignored
        std::fs::create_dir_all(s2.join("nested/deeper")).unwrap();
        std::fs::write(
            s2.join("nested/deeper/SKILL.md"),
            "---\nname: nested\ndescription: no\n---\nno",
        )
        .unwrap();

        let cfg = SkillsConfig {
            custom_dirs: vec![dir.path().join("custom")],
            skills_home: Some(dir.path().join("dshhome")),
            agents_home: Some(dir.path().join("agentshome")),
            ..Default::default()
        };
        write_skill(
            &cfg.custom_dirs[0],
            "gamma",
            "gamma",
            "custom",
            "",
            "gamma body",
        );
        write_skill(
            &dir.path().join("dshhome/skills"),
            "alpha",
            "alpha",
            "user dsh",
            "",
            "user body",
        );
        write_skill(
            &dir.path().join("dshhome/skills/.system"),
            "sys",
            "sys",
            "hidden system",
            "",
            "sys",
        );

        let reg = SkillRegistry::new(&project.join("sub/dir"), cfg);
        let names: Vec<String> = reg.summaries().into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            vec!["alpha", "beta", "flat-skill", "gamma"],
            "{names:?}"
        );
        let alpha = reg.load("alpha").unwrap();
        assert_eq!(alpha.body, "dsh body");
        assert_eq!(alpha.summary.rank, 100);
        let beta = reg.load("beta").unwrap();
        assert!(!beta.summary.invocation.model_invocable);
        assert!(reg.load("nested").is_err());
        assert!(reg.load("Bad_Name").is_err());

        let catalog = reg.catalog_message().unwrap();
        assert!(catalog.contains("`alpha`"), "{catalog}");
        assert!(catalog.contains("`flat-skill`"), "{catalog}");
        assert!(
            !catalog.contains("- `beta`"),
            "disabled skill must be hidden: {catalog}"
        );

        let rendered = render_skill_content(&alpha, 0);
        assert!(rendered.starts_with("<skill_content name=\"alpha\">"));
        assert!(rendered.contains("Base directory for this skill:"));
        assert!(rendered.contains("dsh body"));
    }

    #[tokio::test]
    async fn skill_tool_and_explicit_invocation() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        write_skill(
            &ws.join(".harness/skills"),
            "hello-skill",
            "hello-skill",
            "says hello",
            "",
            "Say hello nicely.",
        );
        write_skill(
            &ws.join(".harness/skills"),
            "secret-skill",
            "secret-skill",
            "user only",
            "disable-model-invocation: true\n",
            "Secret instructions.",
        );
        let cfg = SkillsConfig {
            skills_home: Some(dir.path().join("dshhome")),
            agents_home: Some(dir.path().join("agentshome")),
            ..Default::default()
        };
        let reg = SkillRegistry::new(ws, cfg);
        let tools = ToolRegistry::new();
        register_tools(&tools, reg.clone());

        let ok = tools
            .call("skill", json!({"name": "hello-skill"}))
            .await
            .unwrap();
        assert!(!ok.is_error, "{}", ok.joined_text());
        assert!(ok.joined_text().contains("Say hello nicely."));

        let bad = tools
            .call("skill", json!({"name": "Not_A_Name"}))
            .await
            .unwrap();
        assert!(bad.is_error);
        assert!(bad.joined_text().contains("invalid skill name"));

        let missing = tools.call("skill", json!({"name": "nope"})).await.unwrap();
        assert!(missing.is_error);
        assert!(missing
            .joined_text()
            .contains("unknown or no longer available"));

        let disabled = tools
            .call("skill", json!({"name": "secret-skill"}))
            .await
            .unwrap();
        assert!(disabled.is_error);
        assert!(disabled
            .joined_text()
            .contains("not available for model invocation"));

        // Explicit /name injection works for user-only skills; unknown tokens are ignored.
        let injected = reg.explicit_invocations("please run /secret-skill and /unknown now");
        assert_eq!(injected.len(), 1);
        assert!(injected[0].contains("Secret instructions."));

        let list = tools.call("skills_list", json!({})).await.unwrap();
        assert!(list.joined_text().contains("hello-skill"));
        assert!(list.joined_text().contains("secret-skill"));
    }
    #[test]
    fn skills_can_be_created_disabled_enabled_edited_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let state = dir.path().join("skills.json");
        let cfg = SkillsConfig {
            skills_home: Some(dir.path().join("dsh-home")),
            agents_home: Some(dir.path().join("agents-home")),
            ..Default::default()
        };
        let registry = SkillRegistry::with_state(&ws, cfg, &state);
        let path = registry
            .create_skill(
                "release-checklist",
                "Run before releases",
                Some("when shipping"),
                "1. Run tests.\n2. Tag.",
            )
            .unwrap();
        assert!(path.starts_with(ws.join(".harness/skills/release-checklist")));
        assert!(registry
            .summaries()
            .iter()
            .any(|s| s.name == "release-checklist"));
        assert!(registry
            .catalog_message()
            .unwrap()
            .contains("release-checklist"));

        registry.set_enabled("release-checklist", false).unwrap();
        assert!(registry
            .summaries()
            .iter()
            .all(|s| s.name != "release-checklist"));
        assert!(!registry
            .catalog_message()
            .unwrap_or_default()
            .contains("release-checklist"));
        assert!(registry.load("release-checklist").is_err());
        assert!(registry.load_any("release-checklist").is_ok());
        assert!(registry
            .explicit_invocations("please /release-checklist")
            .is_empty());

        let reopened = SkillRegistry::with_state(&ws, registry.config().clone(), &state);
        assert!(!reopened.is_enabled("release-checklist"));
        assert!(reopened
            .all_summaries()
            .iter()
            .any(|s| s.name == "release-checklist"));
        reopened.set_enabled("release-checklist", true).unwrap();
        reopened
            .update_skill(
                "release-checklist",
                "Updated description",
                None,
                "3. Publish.",
            )
            .unwrap();
        let loaded = reopened.load("release-checklist").unwrap();
        assert!(loaded.summary.description.contains("Updated"));
        assert!(loaded.body.contains("Publish"));
        reopened.delete_skill("release-checklist").unwrap();
        assert!(reopened
            .all_summaries()
            .iter()
            .all(|s| s.name != "release-checklist"));
    }
}
