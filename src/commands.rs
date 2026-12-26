//! IDE commands: the `open_code_plan` command, its hotkey binding, and plan storage.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::tools::fs::Workspace;

/// A parsed keyboard shortcut such as `Ctrl+Alt+P`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// Canonical key name: uppercase single char (`P`, `1`), `F1`..`F12`, `SPACE`, `ENTER`, `TAB`, `ESC`.
    pub key: String,
}

impl Hotkey {
    pub fn parse(spec: &str) -> Result<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut meta = false;
        let mut key: Option<String> = None;
        let parts: Vec<&str> = spec
            .split('+')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            bail!("empty hotkey");
        }
        for (i, part) in parts.iter().enumerate() {
            let lower = part.to_ascii_lowercase();
            let is_last = i == parts.len() - 1;
            match lower.as_str() {
                "ctrl" | "control" => {
                    if is_last {
                        bail!("hotkey `{spec}` has no non-modifier key");
                    }
                    ctrl = true;
                }
                "alt" | "option" | "opt" => {
                    if is_last {
                        bail!("hotkey `{spec}` has no non-modifier key");
                    }
                    alt = true;
                }
                "shift" => {
                    if is_last {
                        bail!("hotkey `{spec}` has no non-modifier key");
                    }
                    shift = true;
                }
                "meta" | "cmd" | "command" | "super" | "win" => {
                    if is_last {
                        bail!("hotkey `{spec}` has no non-modifier key");
                    }
                    meta = true;
                }
                _ => {
                    if !is_last {
                        bail!("unknown hotkey token `{part}` in `{spec}`");
                    }
                    key = Some(
                        Self::canonical_key(part)
                            .ok_or_else(|| anyhow!("unknown key `{part}` in hotkey `{spec}`"))?,
                    );
                }
            }
        }
        let key = key.ok_or_else(|| anyhow!("hotkey `{spec}` has no non-modifier key"))?;
        if !(ctrl || alt || meta) {
            bail!("hotkey `{spec}` needs at least one of Ctrl, Alt or Meta so it does not steal typing");
        }
        Ok(Self {
            ctrl,
            alt,
            shift,
            meta,
            key,
        })
    }

    fn canonical_key(raw: &str) -> Option<String> {
        let upper = raw.to_ascii_uppercase();
        if upper.chars().count() == 1 && upper.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Some(upper);
        }
        if let Some(rest) = upper.strip_prefix('F') {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=12).contains(&n) {
                    return Some(format!("F{n}"));
                }
            }
        }
        match upper.as_str() {
            "SPACE" | "SPACEBAR" => Some("SPACE".into()),
            "ENTER" | "RETURN" => Some("ENTER".into()),
            "TAB" => Some("TAB".into()),
            "ESC" | "ESCAPE" => Some("ESC".into()),
            _ => None,
        }
    }

    /// Canonical display form, e.g. `Ctrl+Alt+P`.
    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.meta {
            parts.push("Meta".to_string());
        }
        parts.push(self.key.clone());
        parts.join("+")
    }

    /// Check a normalized key event (`key` uses the same canonical names).
    pub fn matches(&self, ctrl: bool, alt: bool, shift: bool, meta: bool, key: &str) -> bool {
        let key_upper = key.to_ascii_uppercase();
        self.ctrl == ctrl
            && self.alt == alt
            && self.shift == shift
            && self.meta == meta
            && self.key == key_upper
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodePlan {
    pub title: String,
    /// Workspace-relative path of the plan markdown file.
    pub path: String,
    pub created_at: DateTime<Utc>,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanMeta {
    title: String,
    path: String,
    created_at: DateTime<Utc>,
}

/// Lightweight plan entry (no content) for listings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanMetaView {
    pub title: String,
    pub path: String,
    pub created_at: DateTime<Utc>,
}

impl From<CodePlan> for PlanMetaView {
    fn from(p: CodePlan) -> Self {
        Self {
            title: p.title,
            path: p.path,
            created_at: p.created_at,
        }
    }
}

/// Backing store for code plans under `<workspace>/.harness/plans/`.
pub struct PlanCommand {
    workspace: Arc<Workspace>,
}

impl PlanCommand {
    pub fn new(workspace: Arc<Workspace>) -> Self {
        Self { workspace }
    }

    fn meta_dir(&self) -> PathBuf {
        let canonical = self.workspace.root().join(".harness");
        let legacy = self.workspace.root().join(".mcp-ide");
        // Keep reading and writing an existing legacy workspace directory so
        // earlier saved plans remain visible.
        if !canonical.exists() && legacy.exists() {
            legacy
        } else {
            canonical
        }
    }

    fn plans_dir(&self) -> PathBuf {
        self.meta_dir().join("plans")
    }

    fn current_file(&self) -> PathBuf {
        self.meta_dir().join("current-plan.json")
    }

    /// Execute the `open_code_plan` command: create a new plan (named after
    /// `topic` and seeded with `context`), persist it, and mark it current.
    pub fn open_code_plan(&self, topic: Option<&str>, context: Option<&str>) -> Result<CodePlan> {
        std::fs::create_dir_all(self.plans_dir()).context("creating .harness/plans")?;
        let now = Utc::now();
        let title = topic
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "Untitled plan".to_string());
        let slug = slugify(&title);
        let dir = self.plans_dir();
        std::fs::create_dir_all(&dir)?;
        let stamp = now.format("%Y%m%d-%H%M%S");
        let mut filename = format!("{stamp}-{slug}.md");
        let mut n = 2;
        while dir.join(&filename).exists() {
            filename = format!("{stamp}-{slug}-{n}.md");
            n += 1;
        }
        let full_path = dir.join(&filename);
        let content = plan_markdown(&title, context, now);
        std::fs::write(&full_path, &content)
            .with_context(|| format!("writing {}", full_path.display()))?;

        let rel_path = self.workspace.relative(&full_path);
        let meta = PlanMeta {
            title: title.clone(),
            path: rel_path.clone(),
            created_at: now,
        };
        std::fs::write(self.current_file(), serde_json::to_string_pretty(&meta)?)?;

        Ok(CodePlan {
            title,
            path: rel_path,
            created_at: now,
            content,
        })
    }

    /// Load the most recently opened plan, if any.
    pub fn current(&self) -> Option<CodePlan> {
        let meta_text = std::fs::read_to_string(self.current_file()).ok()?;
        let meta: PlanMeta = serde_json::from_str(&meta_text).ok()?;
        self.load(&meta).ok()
    }

    /// List all saved plans, newest first.
    pub fn list(&self) -> Vec<CodePlan> {
        let Ok(rd) = std::fs::read_dir(self.plans_dir()) else {
            return Vec::new();
        };
        let mut plans: Vec<CodePlan> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("md"))
            .filter_map(|e| {
                let path = e.path();
                let content = std::fs::read_to_string(&path).ok()?;
                let meta = std::fs::metadata(&path).ok()?;
                let created_at: DateTime<Utc> = meta
                    .modified()
                    .ok()
                    .map(DateTime::<Utc>::from)
                    .unwrap_or_else(Utc::now);
                let title = content
                    .lines()
                    .find_map(|l| l.strip_prefix("# Code Plan: "))
                    .unwrap_or("Untitled plan")
                    .to_string();
                Some(CodePlan {
                    title,
                    path: self.workspace.relative(&path),
                    created_at,
                    content,
                })
            })
            .collect();
        plans.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        plans
    }

    fn load(&self, meta: &PlanMeta) -> Result<CodePlan> {
        let full = self.workspace.resolve(&meta.path)?;
        let content = std::fs::read_to_string(&full)
            .with_context(|| format!("reading plan {}", full.display()))?;
        Ok(CodePlan {
            title: meta.title.clone(),
            path: meta.path.clone(),
            created_at: meta.created_at,
            content,
        })
    }
}

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "plan".into()
    } else {
        trimmed
    }
}

fn plan_markdown(title: &str, context: Option<&str>, now: DateTime<Utc>) -> String {
    let context_block = context
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or("- (add relevant files, constraints and prior decisions)");
    format!(
        "# Code Plan: {title}\n\nCreated: {}\nStatus: draft\n\n## Goal\n{title}\n\n## Context\n{context_block}\n\n## Steps\n- [ ] 1. Investigate the affected code and write down findings\n- [ ] 2. Implement the change in small, reviewable edits\n- [ ] 3. Update or add tests covering the new behavior\n\n## Files\n- (list files to create or modify)\n\n## Risks\n- (what could break, and how to detect it)\n\n## Verification\n- [ ] Build succeeds\n- [ ] Tests pass\n",
        now.to_rfc3339()
    )
}

/// Render a plan as a compact summary for UIs.
pub fn plan_summary(plan: &CodePlan) -> String {
    format!("{} ({})", plan.title, plan.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parsing_and_matching() {
        let hk = Hotkey::parse("ctrl + alt + p").unwrap();
        assert!(hk.ctrl && hk.alt && !hk.shift && !hk.meta);
        assert_eq!(hk.key, "P");
        assert_eq!(hk.display(), "Ctrl+Alt+P");
        assert!(hk.matches(true, true, false, false, "p"));
        assert!(!hk.matches(true, false, false, false, "p"));
        assert!(!hk.matches(true, true, true, false, "p"));

        assert_eq!(
            Hotkey::parse("Meta+Shift+F5").unwrap().display(),
            "Shift+Meta+F5"
        );
        assert!(Hotkey::parse("").is_err());
        assert!(Hotkey::parse("Ctrl").is_err());
        assert!(Hotkey::parse("P").is_err(), "bare keys are rejected");
        assert!(Hotkey::parse("Ctrl+Nonsense").is_err());
    }

    #[test]
    fn open_code_plan_writes_and_tracks_current_plan() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let cmd = PlanCommand::new(ws.clone());

        let plan = cmd
            .open_code_plan(Some("Add OAuth login!"), Some("- src/auth.rs"))
            .unwrap();
        assert_eq!(plan.title, "Add OAuth login!");
        assert!(plan.path.starts_with(".harness/plans/"), "{}", plan.path);
        assert!(plan.path.ends_with("-add-oauth-login.md"), "{}", plan.path);
        assert!(plan.content.contains("## Steps"));
        assert!(plan.content.contains("Add OAuth login!"));
        assert!(plan.content.contains("- src/auth.rs"));
        assert!(ws.root().join(&plan.path).is_file());

        let current = cmd.current().unwrap();
        assert_eq!(current.path, plan.path);
        assert_eq!(current.content, plan.content);

        let second = cmd.open_code_plan(None, None).unwrap();
        assert_eq!(second.title, "Untitled plan");
        assert_ne!(second.path, plan.path);
        assert_eq!(cmd.list().len(), 2);
        assert_eq!(cmd.current().unwrap().path, second.path);
    }
}
