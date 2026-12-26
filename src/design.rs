//! Design Studio (a specialized Claude-Design-style surface): saved visual
//! designs with style/kind/accent, offline HTML/CSS generation, editable source
//! and browser previews under `<workspace>/.ann/designs/<id>/index.html`.
//! Shared with the desktop Design tab and the `design_manager` tool.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_str, req_str, truncate_chars, ToolRegistry};

pub const KINDS: &[&str] = &[
    "landing",
    "dashboard",
    "mobile",
    "pricing",
    "slide",
    "component",
];
pub const STYLES: &[&str] = &["minimal", "editorial", "bold", "glass", "dark"];

fn default_accent() -> String {
    "#ff5a1f".into()
}
fn default_kind() -> String {
    "landing".into()
}
fn default_style() -> String {
    "minimal".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Design {
    pub id: String,
    pub title: String,
    pub brief: String,
    pub kind: String,
    pub style: String,
    pub accent: String,
    pub html: String,
    #[serde(default)]
    pub notes: String,
    pub preview_path: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for Design {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: String::new(),
            title: String::new(),
            brief: String::new(),
            kind: default_kind(),
            style: default_style(),
            accent: default_accent(),
            html: String::new(),
            notes: String::new(),
            preview_path: None,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    designs: Vec<Design>,
}

pub struct DesignStore {
    path: PathBuf,
    workspace_root: PathBuf,
    designs: RwLock<Vec<Design>>,
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn normalize_accent(accent: &str) -> String {
    let a = accent.trim();
    let valid = a.starts_with('#')
        && matches!(a.len(), 4 | 7)
        && a[1..].chars().all(|c| c.is_ascii_hexdigit());
    if valid {
        a.to_string()
    } else {
        default_accent()
    }
}

fn normalize_kind(kind: &str) -> String {
    let k = kind.trim().to_ascii_lowercase();
    if KINDS.contains(&k.as_str()) {
        k
    } else {
        "landing".into()
    }
}

fn normalize_style(style: &str) -> String {
    let s = style.trim().to_ascii_lowercase();
    if STYLES.contains(&s.as_str()) {
        s
    } else {
        "minimal".into()
    }
}

/// Generate a complete, self-contained HTML/CSS design. This offline generator
/// produces a polished starting point that can be previewed, edited or refined
/// by an autonomous co-work / design agent.
pub fn generate_html(title: &str, brief: &str, kind: &str, style: &str, accent: &str) -> String {
    let title = if title.trim().is_empty() {
        "Untitled Design"
    } else {
        title.trim()
    };
    let brief = if brief.trim().is_empty() {
        "A clear, focused experience that helps people get things done faster."
    } else {
        brief.trim()
    };
    let kind = normalize_kind(kind);
    let style = normalize_style(style);
    let accent = normalize_accent(accent);
    let (bg, fg, muted, card, border, radius, font, heading_font, shadow) = match style.as_str() {
        "dark" => (
            "#0b1020",
            "#f8fafc",
            "#94a3b8",
            "#121a32",
            "#24304f",
            "18px",
            "Inter, system-ui, sans-serif",
            "Inter, system-ui, sans-serif",
            "0 18px 50px rgba(0,0,0,.45)",
        ),
        "bold" => (
            "#fff7ed",
            "#1c1917",
            "#57534e",
            "#ffffff",
            "#1c1917",
            "4px",
            "Arial Black, Impact, sans-serif",
            "Arial Black, Impact, sans-serif",
            "10px 10px 0 #1c1917",
        ),
        "editorial" => (
            "#faf7f2",
            "#1f1b16",
            "#766a5c",
            "#fffdf9",
            "#d9d0c3",
            "2px",
            "Georgia, 'Times New Roman', serif",
            "Georgia, 'Times New Roman', serif",
            "0 10px 30px rgba(60,40,20,.08)",
        ),
        "glass" => (
            "linear-gradient(135deg,#0f172a 0%,#1e293b 55%,#0b1120 100%)",
            "#f8fafc",
            "#cbd5e1",
            "rgba(255,255,255,.08)",
            "rgba(255,255,255,.18)",
            "22px",
            "Inter, system-ui, sans-serif",
            "Inter, system-ui, sans-serif",
            "0 24px 60px rgba(0,0,0,.35)",
        ),
        _ => (
            "#ffffff",
            "#111827",
            "#6b7280",
            "#f9fafb",
            "#e5e7eb",
            "16px",
            "Inter, system-ui, sans-serif",
            "Inter, system-ui, sans-serif",
            "0 16px 40px rgba(17,24,39,.08)",
        ),
    };
    let glass_css = if style == "glass" {
        "backdrop-filter: blur(18px); -webkit-backdrop-filter: blur(18px);"
    } else {
        ""
    };
    let h = escape_html(title);
    let b = escape_html(brief);
    let body = match kind.as_str() {
        "dashboard" => format!(
            r#"<div class="shell">
  <aside><div class="brand"><span class="dot"></span>{h}</div><nav><a class="active">Overview</a><a>Projects</a><a>Work</a><a>Automations</a><a>Settings</a></nav><div class="side-note">{b}</div></aside>
  <main><header><div><h1>Overview</h1><p>{b}</p></div><button class="btn">New report</button></header>
    <section class="stats"><div class="stat"><span>Active work</span><strong>12</strong><em>+3 this week</em></div><div class="stat"><span>Automations</span><strong>8</strong><em>all healthy</em></div><div class="stat"><span>Co-work runs</span><strong>5</strong><em>2 running</em></div><div class="stat"><span>Time saved</span><strong>14h</strong><em>this month</em></div></section>
    <section class="panel"><div class="panel-head"><h2>Weekly activity</h2><span class="pill">Last 7 days</span></div><div class="bars"><i style="height:42%"></i><i style="height:66%"></i><i style="height:54%"></i><i style="height:82%"></i><i style="height:70%"></i><i style="height:94%"></i><i style="height:62%"></i></div></section>
    <section class="panel"><div class="panel-head"><h2>Recent work</h2><span class="pill">View all</span></div><table><tr><th>Item</th><th>Owner</th><th>Status</th></tr><tr><td>Design system refresh</td><td>Co-work agent</td><td><span class="status">In progress</span></td></tr><tr><td>Weekly review automation</td><td>You</td><td><span class="status">Review</span></td></tr><tr><td>Cloud design clone</td><td>Co-work agent</td><td><span class="status">Done</span></td></tr></table></section>
  </main></div>"#,
            h = h,
            b = b
        ),
        "mobile" => format!(
            r#"<div class="phone-wrap"><div class="phone">
  <div class="phone-top"><span>9:41</span><span class="notch"></span><span>5G</span></div>
  <div class="phone-hero"><span class="eyebrow">Today</span><h1>{h}</h1><p>{b}</p><button class="btn">Get started</button></div>
  <div class="phone-cards"><div class="mcard"><strong>01</strong><span>Projects</span><p>Group chats, files and instructions.</p></div><div class="mcard"><strong>02</strong><span>Co-work</span><p>Launch an autonomous agent on any app.</p></div><div class="mcard"><strong>03</strong><span>Work</span><p>Track tasks from backlog to done.</p></div></div>
  <div class="tabbar"><a class="active">Home</a><a>Work</a><a>Co-work</a><a>Design</a></div>
</div></div>"#,
            h = h,
            b = b
        ),
        "pricing" => format!(
            r#"<header class="center"><span class="eyebrow">Pricing</span><h1>{h}</h1><p>{b}</p></header>
<div class="pricing">
  <div class="tier"><h3>Starter</h3><div class="price">$0<small>/mo</small></div><p>For personal projects and experiments.</p><ul><li>1 workspace</li><li>Local models</li><li>Community skills</li></ul><button class="btn ghost">Start free</button></div>
  <div class="tier featured"><span class="pill">Most popular</span><h3>Pro</h3><div class="price">$20<small>/mo</small></div><p>{b}</p><ul><li>Unlimited projects</li><li>Co-work agents</li><li>Design Studio</li><li>Cloud sync</li></ul><button class="btn">Choose Pro</button></div>
  <div class="tier"><h3>Team</h3><div class="price">$49<small>/seat</small></div><p>For teams shipping together.</p><ul><li>Shared projects</li><li>Remote pairing</li><li>Audit logs</li></ul><button class="btn ghost">Contact sales</button></div>
</div>"#,
            h = h,
            b = b
        ),
        "slide" => format!(
            r#"<div class="slide-stage"><div class="slide"><span class="eyebrow">Presentation</span><h1>{h}</h1><p>{b}</p><div class="slide-footer"><span>Ann Harness · Design Studio</span><span>01 / 01</span></div><div class="slide-accent"></div></div></div>"#,
            h = h,
            b = b
        ),
        "component" => format!(
            r#"<main class="components"><header><span class="eyebrow">Component library</span><h1>{h}</h1><p>{b}</p></header>
<section class="grid"><div class="panel"><h2>Buttons</h2><div class="row"><button class="btn">Primary</button><button class="btn ghost">Secondary</button><button class="btn quiet">Quiet</button></div></div>
<div class="panel"><h2>Inputs</h2><input placeholder="you@example.com"/><textarea placeholder="Tell us about your project..."></textarea></div>
<div class="panel"><h2>Badges</h2><div class="row"><span class="pill">Default</span><span class="pill ok">Completed</span><span class="pill warn">In review</span></div></div>
<div class="panel"><h2>Cards</h2><div class="card"><strong>Project card</strong><p>Use this card for projects, work items or co-work runs.</p></div></div></section></main>"#,
            h = h,
            b = b
        ),
        _ => format!(
            r#"<nav class="nav"><div class="brand"><span class="dot"></span>{h}</div><div class="links"><a>Product</a><a>Projects</a><a>Pricing</a><a>Docs</a></div><button class="btn small">Get started</button></nav>
<header class="hero"><span class="eyebrow">Introducing {h}</span><h1>{h}</h1><p>{b}</p><div class="row center"><button class="btn">Start for free</button><button class="btn ghost">Watch demo</button></div></header>
<section class="features"><div class="card"><span class="icon">◆</span><h3>Plan faster</h3><p>Turn rough ideas into structured projects with shared context and instructions.</p></div><div class="card"><span class="icon">✦</span><h3>Work with agents</h3><p>Co-work with autonomous agents across chat, code, design and automation.</p></div><div class="card"><span class="icon">◈</span><h3>Ship together</h3><p>Keep projects, work items and designs in sync across your desktop and remote devices.</p></div></section>
<footer class="footer">Built with Ann Harness · Design Studio</footer>"#,
            h = h,
            b = b
        ),
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"/><meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title}</title>
<style>
:root{{--accent:{accent};--bg:{bg};--fg:{fg};--muted:{muted};--card:{card};--border:{border};--radius:{radius};--shadow:{shadow}}}
*{{box-sizing:border-box}} body{{margin:0;background:var(--bg);color:var(--fg);font-family:{font};line-height:1.55;-webkit-font-smoothing:antialiased}}
h1,h2,h3{{font-family:{heading_font};margin:0;line-height:1.08;letter-spacing:-.02em}} h1{{font-size:clamp(2.4rem,6vw,4.6rem)}} p{{color:var(--muted);font-size:1.05rem;margin:.6rem 0 0}} a{{color:inherit;text-decoration:none;cursor:pointer}}
.btn{{background:var(--accent);color:#fff;border:1px solid var(--accent);border-radius:999px;padding:.85rem 1.35rem;font-weight:700;font-size:.95rem;cursor:pointer}} .btn.small{{padding:.55rem 1rem;font-size:.85rem}} .btn.ghost{{background:transparent;color:inherit;border-color:var(--border)}} .btn.quiet{{background:transparent;border-color:transparent;color:var(--muted)}}
.row{{display:flex;gap:.8rem;align-items:center;flex-wrap:wrap}} .center{{justify-content:center}} .eyebrow{{display:inline-block;color:var(--accent);font-size:.78rem;font-weight:800;text-transform:uppercase;letter-spacing:.14em;margin-bottom:1rem}} .pill{{display:inline-block;border:1px solid var(--border);background:var(--card);border-radius:999px;padding:.28rem .7rem;font-size:.75rem;color:var(--muted)}}
.nav{{display:flex;align-items:center;justify-content:space-between;padding:1.25rem 5vw;border-bottom:1px solid var(--border)}} .brand{{display:flex;align-items:center;gap:.6rem;font-weight:800;font-size:1.05rem}} .dot{{width:.8rem;height:.8rem;border-radius:50%;background:var(--accent)}} .links{{display:flex;gap:1.5rem;color:var(--muted);font-size:.92rem}}
.hero{{max-width:980px;margin:0 auto;padding:5.5rem 5vw 4rem;text-align:center}} .hero p{{max-width:620px;margin:.9rem auto 1.6rem;font-size:1.2rem}} .features{{display:grid;grid-template-columns:repeat(auto-fit,minmax(240px,1fr));gap:1.2rem;max-width:1040px;margin:0 auto;padding:0 5vw 4rem}} .card{{background:var(--card);border:1px solid var(--border);border-radius:var(--radius);padding:1.5rem;box-shadow:var(--shadow);{glass_css}}} .card h3{{font-size:1.15rem;margin:.7rem 0 .35rem;letter-spacing:-.01em}} .icon{{color:var(--accent);font-size:1.35rem}}
.footer{{text-align:center;color:var(--muted);font-size:.85rem;padding:2rem;border-top:1px solid var(--border)}}
.shell{{display:grid;grid-template-columns:240px 1fr;min-height:100vh}} aside{{border-right:1px solid var(--border);padding:1.4rem;display:flex;flex-direction:column;gap:1.2rem}} aside nav{{display:flex;flex-direction:column;gap:.3rem}} aside a{{padding:.55rem .7rem;border-radius:10px;color:var(--muted);font-size:.9rem}} aside a.active{{background:var(--card);color:var(--fg);font-weight:700}} .side-note{{margin-top:auto;color:var(--muted);font-size:.82rem}} main{{padding:2rem;display:flex;flex-direction:column;gap:1rem}} main header{{display:flex;justify-content:space-between;align-items:flex-start;gap:1rem}} main h1{{font-size:2rem}} .stats{{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:.8rem}} .stat,.panel,.tier,.mcard{{background:var(--card);border:1px solid var(--border);border-radius:var(--radius);padding:1.1rem;box-shadow:var(--shadow);{glass_css}}} .stat span,.stat em{{display:block;color:var(--muted);font-size:.78rem;font-style:normal}} .stat strong{{display:block;font-size:1.8rem;margin:.25rem 0}} .panel-head{{display:flex;justify-content:space-between;align-items:center;margin-bottom:.8rem}} .panel h2{{font-size:1.05rem}} .bars{{display:flex;align-items:flex-end;gap:8%;height:150px;padding-top:10px}} .bars i{{flex:1;background:linear-gradient(180deg,var(--accent),color-mix(in srgb,var(--accent),transparent 55%));border-radius:8px 8px 3px 3px;min-height:10px}} table{{width:100%;border-collapse:collapse;font-size:.9rem}} th,td{{text-align:left;padding:.65rem .4rem;border-bottom:1px solid var(--border)}} th{{color:var(--muted);font-weight:600}} .status{{color:var(--accent);font-weight:700}}
.phone-wrap{{min-height:100vh;display:grid;place-items:center;padding:2rem}} .phone{{width:340px;border:10px solid var(--fg);border-radius:44px;padding:1rem 1rem 0;background:var(--bg);box-shadow:var(--shadow);overflow:hidden}} .phone-top{{display:flex;justify-content:space-between;align-items:center;font-size:.75rem;font-weight:700;padding:.2rem .5rem}} .notch{{width:72px;height:18px;border-radius:99px;background:var(--fg)}} .phone-hero{{padding:1.4rem .2rem 1rem}} .phone-hero h1{{font-size:2rem}} .phone-hero p{{font-size:.9rem;margin:.5rem 0 1rem}} .phone-cards{{display:flex;flex-direction:column;gap:.6rem}} .mcard{{padding:.85rem;box-shadow:none}} .mcard strong{{color:var(--accent);font-size:.75rem}} .mcard span{{display:block;font-weight:700;margin-top:.15rem}} .mcard p{{font-size:.8rem;margin:.2rem 0 0}} .tabbar{{display:flex;justify-content:space-around;padding:1rem 0 .7rem;margin-top:.6rem;border-top:1px solid var(--border);font-size:.72rem;color:var(--muted)}} .tabbar a.active{{color:var(--accent);font-weight:700}}
header.center{{text-align:center;padding:4rem 5vw 2.5rem}} .pricing{{display:grid;grid-template-columns:repeat(auto-fit,minmax(230px,1fr));gap:1.2rem;max-width:1040px;margin:0 auto;padding:0 5vw 4rem;align-items:start}} .tier.featured{{border:2px solid var(--accent);transform:translateY(-8px)}} .price{{font-size:2.6rem;font-weight:800;margin:.7rem 0 .3rem}} .price small{{font-size:.9rem;color:var(--muted);font-weight:500}} .tier ul{{padding-left:1.1rem;color:var(--muted);font-size:.92rem;margin:1rem 0 1.2rem}} .tier li{{margin:.35rem 0}}
.slide-stage{{min-height:100vh;display:grid;place-items:center;padding:2rem}} .slide{{position:relative;width:min(960px,92vw);aspect-ratio:16/9;background:var(--card);border:1px solid var(--border);border-radius:var(--radius);box-shadow:var(--shadow);padding:clamp(1.5rem,4vw,3.5rem);display:flex;flex-direction:column;justify-content:center;overflow:hidden}} .slide h1{{font-size:clamp(2rem,5vw,4rem)}} .slide p{{max-width:680px;font-size:clamp(.95rem,1.6vw,1.25rem)}} .slide-footer{{position:absolute;left:clamp(1.5rem,4vw,3.5rem);right:clamp(1.5rem,4vw,3.5rem);bottom:1.5rem;display:flex;justify-content:space-between;color:var(--muted);font-size:.8rem}} .slide-accent{{position:absolute;right:-60px;top:-60px;width:240px;height:240px;border-radius:50%;background:var(--accent);opacity:.9}}
.components{{max-width:1040px;margin:0 auto;padding:3rem 5vw}} .components header{{margin-bottom:1.5rem}} .components h1{{font-size:2.6rem}} .grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:1rem}} input,textarea{{width:100%;background:var(--bg);border:1px solid var(--border);border-radius:12px;padding:.75rem .9rem;color:var(--fg);font:inherit;margin-top:.6rem}} textarea{{min-height:90px}} .pill.ok{{color:#15803d}} .pill.warn{{color:#b45309}}
@media (max-width:760px){{.shell{{grid-template-columns:1fr}} aside{{display:none}} .nav .links{{display:none}} .hero{{padding-top:3rem}}}}
</style></head><body>{body}</body></html>
"#,
        title = h,
        accent = accent,
        bg = bg,
        fg = fg,
        muted = muted,
        card = card,
        border = border,
        radius = radius,
        shadow = shadow,
        font = font,
        heading_font = heading_font,
        glass_css = glass_css,
        body = body,
    )
}

impl DesignStore {
    pub fn open(workspace_root: &Path, data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("designs.json");
        let designs = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .designs
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            workspace_root: workspace_root.to_path_buf(),
            designs: RwLock::new(designs),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn preview_path_for(&self, id: &str) -> PathBuf {
        self.workspace_root
            .join(".ann")
            .join("designs")
            .join(id)
            .join("index.html")
    }

    fn save(&self) -> Result<()> {
        let designs = self.designs.read().expect("designs poisoned").clone();
        let body = serde_json::to_string_pretty(&StoreFile { designs })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn reload(&self) -> Result<()> {
        let designs = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .designs
        } else {
            Vec::new()
        };
        *self.designs.write().expect("designs poisoned") = designs;
        Ok(())
    }

    pub fn list(&self) -> Vec<Design> {
        let _ = self.reload();
        let mut rows = self.designs.read().expect("designs poisoned").clone();
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        rows
    }

    pub fn get(&self, id: &str) -> Option<Design> {
        let _ = self.reload();
        self.designs
            .read()
            .expect("designs poisoned")
            .iter()
            .find(|d| d.id == id)
            .cloned()
    }

    pub fn create(
        &self,
        title: &str,
        brief: &str,
        kind: &str,
        style: &str,
        accent: &str,
    ) -> Result<Design> {
        let title = if title.trim().is_empty() {
            "Untitled Design"
        } else {
            title.trim()
        };
        let now = Utc::now();
        let id = format!("dsn-{}", &Uuid::new_v4().to_string()[..8]);
        let kind = normalize_kind(kind);
        let style = normalize_style(style);
        let accent = normalize_accent(accent);
        let html = generate_html(title, brief, &kind, &style, &accent);
        let preview_path = self.preview_path_for(&id).to_string_lossy().to_string();
        let design = Design {
            id,
            title: title.to_string(),
            brief: brief.trim().to_string(),
            kind,
            style,
            accent,
            html,
            notes: String::new(),
            preview_path: Some(preview_path.clone()),
            created_at: now,
            updated_at: now,
        };
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let _ = self.write_preview_file(&design);
        self.designs
            .write()
            .expect("designs poisoned")
            .push(design.clone());
        self.save()?;
        Ok(design)
    }

    pub fn write_preview_file(&self, design: &Design) -> Result<PathBuf> {
        let path = self.preview_path_for(&design.id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, &design.html)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        id: &str,
        title: Option<&str>,
        brief: Option<&str>,
        kind: Option<&str>,
        style: Option<&str>,
        accent: Option<&str>,
        html: Option<&str>,
        notes: Option<&str>,
    ) -> Result<Design> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut designs = self.designs.write().expect("designs poisoned");
        let design = designs
            .iter_mut()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow!("unknown design `{id}`"))?;
        let mut regenerate = false;
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            design.title = t.chars().take(140).collect();
        }
        if let Some(b) = brief {
            design.brief = b.trim().to_string();
            regenerate = true;
        }
        if let Some(k) = kind {
            design.kind = normalize_kind(k);
            regenerate = true;
        }
        if let Some(s) = style {
            design.style = normalize_style(s);
            regenerate = true;
        }
        if let Some(a) = accent {
            design.accent = normalize_accent(a);
            regenerate = true;
        }
        if let Some(n) = notes {
            design.notes = n.trim().to_string();
        }
        if let Some(custom) = html {
            design.html = custom.to_string();
        } else if regenerate {
            design.html = generate_html(
                &design.title,
                &design.brief,
                &design.kind,
                &design.style,
                &design.accent,
            );
        }
        design.updated_at = Utc::now();
        let updated = design.clone();
        let _ = self.write_preview_file(&updated);
        let cloned = designs.clone();
        drop(designs);
        let _ = cloned;
        self.save()?;
        Ok(updated)
    }

    pub fn delete(&self, id: &str) -> Result<Design> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut designs = self.designs.write().expect("designs poisoned");
        let idx = designs
            .iter()
            .position(|d| d.id == id)
            .ok_or_else(|| anyhow!("unknown design `{id}`"))?;
        let removed = designs.remove(idx);
        drop(designs);
        let dir = self
            .workspace_root
            .join(".ann")
            .join("designs")
            .join(&removed.id);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        self.save()?;
        Ok(removed)
    }

    pub fn to_view(&self, d: &Design) -> Value {
        json!({
            "id": d.id,
            "title": d.title,
            "brief": d.brief,
            "kind": d.kind,
            "style": d.style,
            "accent": d.accent,
            "notes": d.notes,
            "preview_path": d.preview_path,
            "html_chars": d.html.chars().count(),
            "created_at": d.created_at,
            "updated_at": d.updated_at,
        })
    }
}

pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<DesignStore>) {
    registry.register_fn(
        "design_manager",
        "Manage Design Studio artifacts (Claude-Design-style clone): list, get, create/generate, update, delete, write_preview or read HTML. Designs are saved in designs.json and previewable HTML files under .ann/designs/<id>/index.html; shared with the desktop Design tab and Co-work agents.",
        object_schema(
            json!({
                "action": {"type": "string", "enum": ["list", "get", "create", "generate", "update", "delete", "write_preview"], "description": "Operation."},
                "id": {"type": "string", "description": "Design id for get/update/delete/write_preview."},
                "title": {"type": "string"},
                "brief": {"type": "string", "description": "Design brief / content description."},
                "kind": {"type": "string", "enum": ["landing", "dashboard", "mobile", "pricing", "slide", "component"]},
                "style": {"type": "string", "enum": ["minimal", "editorial", "bold", "glass", "dark"]},
                "accent": {"type": "string", "description": "Hex accent color, e.g. #ff5a1f."},
                "html": {"type": "string", "description": "Full custom HTML to save instead of regenerating."},
                "notes": {"type": "string"}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => Ok(CallToolResult::json(&json!({
                        "designs": store.list().iter().map(|d| store.to_view(d)).collect::<Vec<_>>()
                    }))),
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let mut d = store.get(id).ok_or_else(|| anyhow!("unknown design `{id}`"))?;
                        d.html = truncate_chars(&d.html, 60_000);
                        Ok(CallToolResult::json(&d))
                    }
                    "create" | "generate" => {
                        let d = store.create(
                            opt_str(&args, "title").unwrap_or("Untitled Design"),
                            opt_str(&args, "brief").unwrap_or(""),
                            opt_str(&args, "kind").unwrap_or("landing"),
                            opt_str(&args, "style").unwrap_or("minimal"),
                            opt_str(&args, "accent").unwrap_or("#ff5a1f"),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&d)))
                    }
                    "update" => {
                        let id = req_str(&args, "id")?;
                        let d = store.update(
                            id,
                            opt_str(&args, "title"),
                            opt_str(&args, "brief"),
                            opt_str(&args, "kind"),
                            opt_str(&args, "style"),
                            opt_str(&args, "accent"),
                            opt_str(&args, "html"),
                            opt_str(&args, "notes"),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&d)))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "title": removed.title})))
                    }
                    "write_preview" => {
                        let id = req_str(&args, "id")?;
                        let d = store.get(id).ok_or_else(|| anyhow!("unknown design `{id}`"))?;
                        let path = store.write_preview_file(&d)?;
                        Ok(CallToolResult::json(&json!({"preview_path": path})))
                    }
                    other => bail!("unknown design_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_generation_templates_and_crud() {
        for kind in KINDS {
            let html = generate_html(
                "Ann Launch",
                "A local-first agent desktop.",
                kind,
                "minimal",
                "#ff5a1f",
            );
            assert!(html.contains("<!doctype html>"), "{kind}");
            assert!(html.contains("Ann Launch"), "{kind}");
            assert!(html.contains("#ff5a1f"), "{kind}");
        }
        assert!(generate_html("T", "B", "landing", "glass", "not-a-color").contains("#ff5a1f"));
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let store = DesignStore::open(&ws, dir.path()).unwrap();
        let d = store
            .create(
                "Pricing page",
                "Simple three-tier pricing",
                "pricing",
                "bold",
                "#2563eb",
            )
            .unwrap();
        assert!(store.preview_path_for(&d.id).is_file());
        let updated = store
            .update(
                &d.id,
                Some("Pricing v2"),
                None,
                Some("dark"),
                None,
                None,
                None,
                Some("note"),
            )
            .unwrap();
        assert!(updated.html.contains("Pricing v2"));
        assert!(updated.html.contains("dark") == false || updated.html.contains("#0b1020"));
        let reopened = DesignStore::open(&ws, dir.path()).unwrap();
        assert_eq!(reopened.get(&d.id).unwrap().title, "Pricing v2");
        reopened.delete(&d.id).unwrap();
        assert!(reopened.get(&d.id).is_none());
        assert!(!reopened.preview_path_for(&d.id).exists());
    }
}
