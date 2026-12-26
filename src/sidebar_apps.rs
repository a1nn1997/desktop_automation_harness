//! User-created sidebar apps (personalized pages) shared by the desktop UI
//! sidebar, the `sidebar_app_manager` tool and persistent workspace storage.
//!
//! A sidebar app is either a native checklist/collection (todo lists, notes,
//! trackers) rendered inside Harness UI, an HTML/JS page saved under
//! `<workspace>/.ann/sidebar-apps/<id>/index.html`, or both. Every app gets a
//! stable entry in the left sidebar and persists its data in
//! `<data_dir>/sidebar_apps.json`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_bool, opt_str, req_str, truncate_chars, ToolRegistry};

const MAX_APPS: usize = 64;
const MAX_ITEMS: usize = 500;
const MAX_NAME_CHARS: usize = 60;
const MAX_TEXT_CHARS: usize = 500;
const MAX_HTML_BYTES: usize = 2_000_000;

fn default_kind() -> String {
    "checklist".into()
}
fn default_icon() -> String {
    "check".into()
}
fn default_item_label() -> String {
    "Task".into()
}
fn default_placeholder() -> String {
    "Add a task".into()
}
fn default_count_label() -> String {
    "{count} active".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarItem {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub created_at: DateTime<Utc>,
}

impl Default for SidebarItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            text: String::new(),
            done: false,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarApp {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    /// `checklist` renders the native item list; `html` opens the persistent
    /// HTML preview file. Apps with both fields render both sections.
    pub kind: String,
    pub item_label: String,
    pub placeholder: String,
    pub supports_done: bool,
    pub show_filters: bool,
    pub show_clear_completed: bool,
    pub count_label: String,
    pub items: Vec<SidebarItem>,
    pub html: Option<String>,
    pub preview_path: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for SidebarApp {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            icon: default_icon(),
            kind: default_kind(),
            item_label: default_item_label(),
            placeholder: default_placeholder(),
            supports_done: true,
            show_filters: true,
            show_clear_completed: true,
            count_label: default_count_label(),
            items: Vec::new(),
            html: None,
            preview_path: None,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    apps: Vec<SidebarApp>,
}

pub struct SidebarAppStore {
    path: PathBuf,
    workspace_root: PathBuf,
    apps: RwLock<Vec<SidebarApp>>,
}

#[derive(Debug, Clone, Default)]
pub struct SidebarAppUpdate {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub kind: Option<String>,
    pub item_label: Option<String>,
    pub placeholder: Option<String>,
    pub supports_done: Option<bool>,
    pub show_filters: Option<bool>,
    pub show_clear_completed: Option<bool>,
    pub count_label: Option<String>,
    pub html: Option<String>,
}

fn clean_name(raw: &str) -> Result<String> {
    let name: String = raw.trim().chars().take(MAX_NAME_CHARS).collect();
    if name.is_empty() {
        bail!("sidebar app name must not be empty");
    }
    Ok(name)
}

fn normalize_kind(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "todo" | "list" | "checklist" | "tasks" | "tracker" | "notes" => {
            Ok("checklist".into())
        }
        "html" | "page" | "web" | "visualization" | "visualizer" => Ok("html".into()),
        other => bail!("unknown sidebar app kind `{other}` (use checklist or html)"),
    }
}

fn normalize_icon(raw: &str) -> String {
    let icon = raw.trim().to_ascii_lowercase();
    if matches!(
        icon.as_str(),
        "check"
            | "todo"
            | "list"
            | "book"
            | "notes"
            | "code"
            | "design"
            | "globe"
            | "layers"
            | "sparkle"
            | "work"
            | "message"
    ) {
        icon
    } else {
        default_icon()
    }
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}

fn validate_html(html: &str) -> Result<()> {
    if html.len() > MAX_HTML_BYTES {
        bail!(
            "sidebar app HTML is too large ({} bytes; limit {} bytes)",
            html.len(),
            MAX_HTML_BYTES
        );
    }
    Ok(())
}

impl SidebarAppStore {
    pub fn open(workspace_root: &Path, data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("sidebar_apps.json");
        let apps = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .apps
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            workspace_root: workspace_root.to_path_buf(),
            apps: RwLock::new(apps),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn preview_path_for(&self, id: &str) -> PathBuf {
        self.workspace_root
            .join(".ann")
            .join("sidebar-apps")
            .join(id)
            .join("index.html")
    }

    fn save(&self) -> Result<()> {
        let apps = self.apps.read().expect("sidebar apps poisoned").clone();
        let body = serde_json::to_string_pretty(&StoreFile { apps })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn reload(&self) -> Result<()> {
        let apps = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .apps
        } else {
            Vec::new()
        };
        *self.apps.write().expect("sidebar apps poisoned") = apps;
        Ok(())
    }

    pub fn list(&self) -> Vec<SidebarApp> {
        let _ = self.reload();
        let mut rows = self.apps.read().expect("sidebar apps poisoned").clone();
        rows.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        rows
    }

    pub fn get(&self, id_or_name: &str) -> Option<SidebarApp> {
        let _ = self.reload();
        let key = id_or_name.trim();
        if key.is_empty() {
            return None;
        }
        let apps = self.apps.read().expect("sidebar apps poisoned");
        apps.iter()
            .find(|a| a.id == key)
            .or_else(|| apps.iter().find(|a| a.name.eq_ignore_ascii_case(key)))
            .cloned()
    }

    pub fn write_preview_file(&self, app: &SidebarApp) -> Result<PathBuf> {
        let html = app
            .html
            .as_deref()
            .ok_or_else(|| anyhow!("sidebar app `{}` has no HTML preview", app.name))?;
        let path = self.preview_path_for(&app.id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, html).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        icon: Option<&str>,
        kind: Option<&str>,
        item_label: Option<&str>,
        placeholder: Option<&str>,
        supports_done: Option<bool>,
        show_filters: Option<bool>,
        show_clear_completed: Option<bool>,
        count_label: Option<&str>,
        html: Option<&str>,
    ) -> Result<SidebarApp> {
        let name = clean_name(name)?;
        let kind = normalize_kind(kind.unwrap_or(""))?;
        if kind == "html" && html.map(str::trim).unwrap_or("").is_empty() {
            bail!("sidebar app kind `html` requires the `html` argument");
        }
        if let Some(html) = html {
            validate_html(html)?;
        }
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut apps = self.apps.write().expect("sidebar apps poisoned");
        if apps.len() >= MAX_APPS {
            bail!("sidebar app limit reached ({MAX_APPS})");
        }
        if apps.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
            bail!("a sidebar app named `{name}` already exists");
        }
        let id = format!("app-{}", &Uuid::new_v4().to_string()[..8]);
        let now = Utc::now();
        let mut app = SidebarApp {
            id: id.clone(),
            name,
            description: clean_text(description, 600),
            icon: normalize_icon(icon.unwrap_or(if kind == "html" { "code" } else { "check" })),
            kind: kind.clone(),
            item_label: clean_text(item_label.unwrap_or("Task"), 40),
            placeholder: clean_text(placeholder.unwrap_or("Add a task"), 100),
            supports_done: supports_done.unwrap_or(kind != "html"),
            show_filters: show_filters.unwrap_or(kind != "html"),
            show_clear_completed: show_clear_completed.unwrap_or(kind != "html"),
            count_label: clean_text(count_label.unwrap_or("{count} active"), 80),
            items: Vec::new(),
            html: html.map(str::to_string),
            preview_path: None,
            created_at: now,
            updated_at: now,
        };
        if app.item_label.is_empty() {
            app.item_label = default_item_label();
        }
        if app.placeholder.is_empty() {
            app.placeholder = default_placeholder();
        }
        if app.count_label.is_empty() {
            app.count_label = default_count_label();
        }
        if app.html.is_some() {
            app.preview_path = Some(self.preview_path_for(&id).to_string_lossy().to_string());
            let _ = self.write_preview_file(&app);
        }
        apps.push(app.clone());
        drop(apps);
        self.save()?;
        Ok(app)
    }

    pub fn update(&self, id_or_name: &str, patch: SidebarAppUpdate) -> Result<SidebarApp> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut apps = self.apps.write().expect("sidebar apps poisoned");
        let idx = apps
            .iter()
            .position(|a| {
                a.id == id_or_name.trim() || a.name.eq_ignore_ascii_case(id_or_name.trim())
            })
            .ok_or_else(|| anyhow!("unknown sidebar app `{id_or_name}`"))?;
        if let Some(name) = patch.name.clone() {
            let name = clean_name(&name)?;
            let duplicate = apps
                .iter()
                .enumerate()
                .any(|(i, a)| i != idx && a.name.eq_ignore_ascii_case(&name));
            if duplicate {
                bail!("a sidebar app named `{name}` already exists");
            }
        }
        let app = &mut apps[idx];
        if let Some(name) = patch.name {
            app.name = clean_name(&name)?;
        }
        if let Some(description) = patch.description {
            app.description = clean_text(&description, 600);
        }
        if let Some(icon) = patch.icon {
            app.icon = normalize_icon(&icon);
        }
        if let Some(kind) = patch.kind {
            app.kind = normalize_kind(&kind)?;
        }
        if let Some(label) = patch.item_label {
            let label = clean_text(&label, 40);
            if !label.is_empty() {
                app.item_label = label;
            }
        }
        if let Some(placeholder) = patch.placeholder {
            let placeholder = clean_text(&placeholder, 100);
            if !placeholder.is_empty() {
                app.placeholder = placeholder;
            }
        }
        if let Some(v) = patch.supports_done {
            app.supports_done = v;
        }
        if let Some(v) = patch.show_filters {
            app.show_filters = v;
        }
        if let Some(v) = patch.show_clear_completed {
            app.show_clear_completed = v;
        }
        if let Some(label) = patch.count_label {
            let label = clean_text(&label, 80);
            if !label.is_empty() {
                app.count_label = label;
            }
        }
        if let Some(html) = patch.html {
            validate_html(&html)?;
            app.html = if html.trim().is_empty() {
                None
            } else {
                Some(html)
            };
        }
        if app.kind == "html" && app.html.is_none() {
            bail!("sidebar app kind `html` requires `html` content");
        }
        app.preview_path = app
            .html
            .as_ref()
            .map(|_| self.preview_path_for(&app.id).to_string_lossy().to_string());
        app.updated_at = Utc::now();
        let updated = app.clone();
        if updated.html.is_some() {
            let _ = self.write_preview_file(&updated);
        }
        drop(apps);
        self.save()?;
        Ok(updated)
    }

    pub fn delete(&self, id_or_name: &str) -> Result<SidebarApp> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut apps = self.apps.write().expect("sidebar apps poisoned");
        let idx = apps
            .iter()
            .position(|a| {
                a.id == id_or_name.trim() || a.name.eq_ignore_ascii_case(id_or_name.trim())
            })
            .ok_or_else(|| anyhow!("unknown sidebar app `{id_or_name}`"))?;
        let removed = apps.remove(idx);
        drop(apps);
        let dir = self
            .workspace_root
            .join(".ann")
            .join("sidebar-apps")
            .join(&removed.id);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        self.save()?;
        Ok(removed)
    }

    fn with_app_mut<T>(
        &self,
        id_or_name: &str,
        f: impl FnOnce(&mut SidebarApp) -> Result<T>,
    ) -> Result<(SidebarApp, T)> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut apps = self.apps.write().expect("sidebar apps poisoned");
        let app = apps
            .iter_mut()
            .find(|a| a.id == id_or_name.trim() || a.name.eq_ignore_ascii_case(id_or_name.trim()))
            .ok_or_else(|| anyhow!("unknown sidebar app `{id_or_name}`"))?;
        let value = f(app)?;
        app.updated_at = Utc::now();
        let updated = app.clone();
        drop(apps);
        self.save()?;
        Ok((updated, value))
    }

    pub fn add_item(&self, id_or_name: &str, text: &str) -> Result<(SidebarApp, SidebarItem)> {
        let text = clean_text(text, MAX_TEXT_CHARS);
        if text.is_empty() {
            bail!("item text must not be empty");
        }
        self.with_app_mut(id_or_name, |app| {
            if app.kind == "html" && !app.supports_done && app.items.is_empty() {
                bail!(
                    "sidebar app `{}` is an HTML page and does not accept native checklist items",
                    app.name
                );
            }
            if app.items.len() >= MAX_ITEMS {
                bail!("item limit reached ({MAX_ITEMS})");
            }
            let item = SidebarItem {
                id: format!("item-{}", &Uuid::new_v4().to_string()[..8]),
                text,
                done: false,
                created_at: Utc::now(),
            };
            app.items.push(item.clone());
            Ok(item)
        })
    }

    pub fn toggle_item(&self, id_or_name: &str, item_id: &str) -> Result<SidebarApp> {
        let item_id = item_id.trim();
        if item_id.is_empty() {
            bail!("item_id must not be empty");
        }
        self.with_app_mut(id_or_name, |app| {
            let item = app
                .items
                .iter_mut()
                .find(|i| i.id == item_id)
                .ok_or_else(|| anyhow!("unknown item `{item_id}`"))?;
            item.done = !item.done;
            Ok(())
        })
        .map(|(app, _)| app)
    }

    pub fn delete_item(&self, id_or_name: &str, item_id: &str) -> Result<SidebarApp> {
        let item_id = item_id.trim();
        if item_id.is_empty() {
            bail!("item_id must not be empty");
        }
        self.with_app_mut(id_or_name, |app| {
            let before = app.items.len();
            app.items.retain(|i| i.id != item_id);
            if app.items.len() == before {
                bail!("unknown item `{item_id}`");
            }
            Ok(())
        })
        .map(|(app, _)| app)
    }

    pub fn clear_completed(&self, id_or_name: &str) -> Result<SidebarApp> {
        self.with_app_mut(id_or_name, |app| {
            app.items.retain(|i| !i.done);
            Ok(())
        })
        .map(|(app, _)| app)
    }

    pub fn reset_items(&self, id_or_name: &str) -> Result<SidebarApp> {
        self.with_app_mut(id_or_name, |app| {
            app.items.clear();
            Ok(())
        })
        .map(|(app, _)| app)
    }

    pub fn to_view(&self, app: &SidebarApp) -> Value {
        json!({
            "id": app.id,
            "name": app.name,
            "description": app.description,
            "icon": app.icon,
            "kind": app.kind,
            "item_label": app.item_label,
            "placeholder": app.placeholder,
            "supports_done": app.supports_done,
            "show_filters": app.show_filters,
            "show_clear_completed": app.show_clear_completed,
            "count_label": app.count_label,
            "items": app.items,
            "item_count": app.items.len(),
            "active_count": app.items.iter().filter(|i| !i.done).count(),
            "has_html": app.html.is_some(),
            "preview_path": app.preview_path,
            "created_at": app.created_at,
            "updated_at": app.updated_at,
        })
    }
}

pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<SidebarAppStore>) {
    registry.register_fn(
        "sidebar_app_manager",
        "Create and manage custom apps/pages in the Harness UI left sidebar (personalized pages). Use this when the user asks to visualize or build a todo list, checklist, notes, tracker, interactive page or UI app in Harness. For a functional native app use kind='checklist' (optional item_label/placeholder/supports_done/show_filters/show_clear_completed/count_label). For a custom HTML/CSS/JS visualization provide full self-contained `html` (kind='html' or alongside a checklist): it is saved persistently under .ann/sidebar-apps/<id>/index.html and opened from the sidebar page in the browser, with no temporary HTTP server. Actions: list, get, create, update, delete, add_item, toggle_item, delete_item, clear_completed, reset_items, write_preview. The app appears immediately in the Harness UI sidebar.",
        object_schema(
            json!({
                "action": {"type": "string", "enum": ["list", "get", "create", "update", "delete", "add_item", "toggle_item", "delete_item", "clear_completed", "reset_items", "write_preview"], "description": "Operation."},
                "id": {"type": "string", "description": "Sidebar app id or name."},
                "name": {"type": "string", "description": "Sidebar label/name shown in the app."},
                "description": {"type": "string"},
                "icon": {"type": "string", "description": "Optional icon hint: check, list, book, code, design, globe, layers, sparkle, work, message."},
                "kind": {"type": "string", "enum": ["checklist", "html"], "description": "Native interactive checklist/collection or HTML page (or both when html is supplied)."},
                "item_label": {"type": "string", "description": "Singular label for checklist items, e.g. Task, Note, Bookmark."},
                "placeholder": {"type": "string", "description": "Input placeholder."},
                "supports_done": {"type": "boolean", "description": "Whether items have a done checkbox (default true for checklist)."},
                "show_filters": {"type": "boolean", "description": "Show All/Active/Done filters (default true for checklist)."},
                "show_clear_completed": {"type": "boolean", "description": "Show Clear completed (default true for checklist)."},
                "count_label": {"type": "string", "description": "Footer label template with {count}, default '{count} active'."},
                "html": {"type": "string", "description": "Full self-contained HTML/CSS/JS page for the sidebar app."},
                "text": {"type": "string", "description": "Checklist item text for add_item."},
                "item_id": {"type": "string", "description": "Item id for toggle_item/delete_item."}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => Ok(CallToolResult::json(&json!({
                        "apps": store.list().iter().map(|a| store.to_view(a)).collect::<Vec<_>>()
                    }))),
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let app = store.get(id).ok_or_else(|| anyhow!("unknown sidebar app `{id}`"))?;
                        let mut view = store.to_view(&app);
                        if let Some(obj) = view.as_object_mut() {
                            if let Some(html) = &app.html {
                                obj.insert("html".into(), json!(truncate_chars(html, 60_000)));
                            }
                        }
                        Ok(CallToolResult::json(&view))
                    }
                    "create" => {
                        let name = opt_str(&args, "name")
                            .or_else(|| opt_str(&args, "title"))
                            .unwrap_or("Untitled App");
                        let app = store.create(
                            name,
                            opt_str(&args, "description").unwrap_or(""),
                            opt_str(&args, "icon"),
                            opt_str(&args, "kind"),
                            opt_str(&args, "item_label"),
                            opt_str(&args, "placeholder"),
                            opt_bool(&args, "supports_done")?,
                            opt_bool(&args, "show_filters")?,
                            opt_bool(&args, "show_clear_completed")?,
                            opt_str(&args, "count_label"),
                            opt_str(&args, "html"),
                        )?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "update" => {
                        let id = req_str(&args, "id")?;
                        let patch = SidebarAppUpdate {
                            name: opt_str(&args, "name").or_else(|| opt_str(&args, "title")).map(str::to_string),
                            description: opt_str(&args, "description").map(str::to_string),
                            icon: opt_str(&args, "icon").map(str::to_string),
                            kind: opt_str(&args, "kind").map(str::to_string),
                            item_label: opt_str(&args, "item_label").map(str::to_string),
                            placeholder: opt_str(&args, "placeholder").map(str::to_string),
                            supports_done: opt_bool(&args, "supports_done")?,
                            show_filters: opt_bool(&args, "show_filters")?,
                            show_clear_completed: opt_bool(&args, "show_clear_completed")?,
                            count_label: opt_str(&args, "count_label").map(str::to_string),
                            html: opt_str(&args, "html").map(str::to_string),
                        };
                        let app = store.update(id, patch)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "name": removed.name})))
                    }
                    "add_item" => {
                        let id = req_str(&args, "id")?;
                        let text = req_str(&args, "text")?;
                        let (app, item) = store.add_item(id, text)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app), "item": item})))
                    }
                    "toggle_item" => {
                        let id = req_str(&args, "id")?;
                        let item_id = req_str(&args, "item_id")?;
                        let app = store.toggle_item(id, item_id)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "delete_item" => {
                        let id = req_str(&args, "id")?;
                        let item_id = req_str(&args, "item_id")?;
                        let app = store.delete_item(id, item_id)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "clear_completed" => {
                        let id = req_str(&args, "id")?;
                        let app = store.clear_completed(id)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "reset_items" => {
                        let id = req_str(&args, "id")?;
                        let app = store.reset_items(id)?;
                        Ok(CallToolResult::json(&json!({"app": store.to_view(&app)})))
                    }
                    "write_preview" => {
                        let id = req_str(&args, "id")?;
                        let app = store.get(id).ok_or_else(|| anyhow!("unknown sidebar app `{id}`"))?;
                        let path = store.write_preview_file(&app)?;
                        Ok(CallToolResult::json(&json!({"preview_path": path})))
                    }
                    other => bail!("unknown sidebar_app_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_persists_and_manages_sidebar_apps() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let data = dir.path().join("data");
        let store = SidebarAppStore::open(&ws, &data).unwrap();
        let registry = Arc::new(ToolRegistry::new());
        register_tools(&registry, store.clone());

        let created = registry
            .call(
                "sidebar_app_manager",
                json!({
                    "action": "create",
                    "name": "Todo",
                    "description": "Personal task list",
                    "kind": "checklist",
                    "item_label": "Task",
                    "placeholder": "What needs doing?",
                    "count_label": "{count} items left"
                }),
            )
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.joined_text());
        let view: Value = serde_json::from_str(&created.joined_text()).unwrap();
        let id = view["app"]["id"].as_str().unwrap().to_string();
        assert_eq!(view["app"]["name"], "Todo");
        assert_eq!(view["app"]["item_count"], 0);

        let added = registry
            .call(
                "sidebar_app_manager",
                json!({"action": "add_item", "id": "Todo", "text": "Buy milk"}),
            )
            .await
            .unwrap();
        assert!(!added.is_error, "{}", added.joined_text());
        let added: Value = serde_json::from_str(&added.joined_text()).unwrap();
        let item_id = added["item"]["id"].as_str().unwrap().to_string();
        assert_eq!(added["app"]["active_count"], 1);

        registry
            .call(
                "sidebar_app_manager",
                json!({"action": "toggle_item", "id": id, "item_id": item_id}),
            )
            .await
            .unwrap();
        let done = store.get("Todo").unwrap();
        assert!(done.items[0].done);

        let reopened = SidebarAppStore::open(&ws, &data).unwrap();
        assert_eq!(reopened.list().len(), 1);
        assert_eq!(reopened.get("Todo").unwrap().items[0].text, "Buy milk");

        registry
            .call(
                "sidebar_app_manager",
                json!({"action": "clear_completed", "id": id}),
            )
            .await
            .unwrap();
        assert!(store.get(&id).unwrap().items.is_empty());

        let html = registry
            .call(
                "sidebar_app_manager",
                json!({
                    "action": "create",
                    "name": "Graph Visualizer",
                    "kind": "html",
                    "html": "<!doctype html><title>Graph</title><canvas id='g'></canvas>"
                }),
            )
            .await
            .unwrap();
        assert!(!html.is_error, "{}", html.joined_text());
        let html_view: Value = serde_json::from_str(&html.joined_text()).unwrap();
        let html_id = html_view["app"]["id"].as_str().unwrap();
        let preview = store.preview_path_for(html_id);
        assert!(preview.is_file());
        assert!(std::fs::read_to_string(&preview)
            .unwrap()
            .contains("<canvas id='g'>"));

        let html_only = registry
            .call(
                "sidebar_app_manager",
                json!({"action": "add_item", "id": html_id, "text": "nope"}),
            )
            .await
            .unwrap();
        assert!(html_only.is_error);

        let _ = registry
            .call(
                "sidebar_app_manager",
                json!({"action": "delete", "id": "Graph Visualizer"}),
            )
            .await
            .unwrap();
        assert!(!preview.exists());
        assert_eq!(store.list().len(), 1);
    }
}
