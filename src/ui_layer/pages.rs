//! Secondary surfaces: Plugins (built-in settings, experimental toggles,
//! connectors, catalog), Automation tasks (workflow templates + schedules),
//! Code review (git summary, review settings, plans), Tools (enable/disable,
//! custom tool CRUD, multi-model orchestration), Skills (add/edit/enable) and
//! Subagents (presets + models).

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};
use egui::text::LayoutJob;

use super::theme::*;
use super::widgets::*;
use super::*;

const PAGE_MAX_W: f32 = 1040.0;

/// Centered page scroll container with consistent padding.
pub(super) fn page_scroll(ui: &mut Ui, t: &Theme, id: &str, add: impl FnOnce(&mut Ui)) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.bg);
    ScrollArea::vertical()
        .id_salt(("harness-page", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail = ui.available_width();
            let content_w = (avail - 72.0).max(420.0).min(PAGE_MAX_W);
            let pad = ((avail - content_w) / 2.0).max(28.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(pad);
                ui.vertical(|ui| {
                    ui.set_width(content_w);
                    // Inner rows inherit a small horizontal gap (the outer vertical
                    // layout uses explicit add_space calls for vertical rhythm).
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    ui.add_space(30.0);
                    add(ui);
                    ui.add_space(40.0);
                });
            });
        });
}

pub(super) fn section_caption(ui: &mut Ui, t: &Theme, text: &str) {
    ui.add_space(22.0);
    ui.label(RichText::new(text).font(font_regular(12.0)).color(t.text2));
    ui.add_space(8.0);
}

pub(super) fn chip(ui: &mut Ui, t: &Theme, label: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_regular(11.0), t.text2);
    let size = galley.size() + vec2(14.0, 6.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), t.card_soft);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, t.border),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + vec2(7.0, 3.0), galley, t.text2);
}

pub(super) fn selectable_pill(ui: &mut Ui, t: &Theme, label: &str, selected: bool) -> bool {
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_regular(12.0), t.text);
    let size = g.size() + vec2(18.0, 10.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(9),
        if selected {
            t.accent_soft
        } else if resp.hovered() {
            t.row_hover
        } else {
            t.card_soft
        },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, if selected { t.accent } else { t.border_strong }),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        if selected {
            font_medium(12.0)
        } else {
            font_regular(12.0)
        },
        if selected { t.accent_text } else { t.text2 },
    );
    resp.clicked()
}

pub(super) fn combo_string(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    current: &str,
    options: &[String],
    width: f32,
) -> Option<String> {
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(
            RichText::new(current)
                .font(font_regular(12.5))
                .color(t.text),
        )
        .show_ui(ui, |ui| {
            for opt in options {
                let selected = opt == current;
                if ui
                    .selectable_label(
                        selected,
                        RichText::new(opt).font(font_regular(12.5)).color(t.text),
                    )
                    .clicked()
                    && !selected
                {
                    chosen = Some(opt.clone());
                }
            }
        });
    chosen
}

pub(super) fn labeled_input(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    value: &mut String,
    hint: &str,
    width: f32,
) {
    ui.label(RichText::new(label).font(font_regular(12.0)).color(t.text2));
    ui.add_space(2.0);
    text_field(ui, t, value, hint, width);
    ui.add_space(6.0);
}

pub(super) fn labeled_multiline(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    value: &mut String,
    hint: &str,
    rows: usize,
    width: f32,
) {
    ui.label(RichText::new(label).font(font_regular(12.0)).color(t.text2));
    ui.add_space(2.0);
    egui::Frame::new()
        .fill(t.input_bg)
        .stroke(Stroke::new(1.0, t.border_strong))
        .corner_radius(10)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.add(
                TextEdit::multiline(value)
                    .frame(false)
                    .font(font_regular(12.5))
                    .text_color(t.text)
                    .hint_text(RichText::new(hint).font(font_regular(12.5)).color(t.text3))
                    .desired_width(width - 20.0)
                    .desired_rows(rows)
                    .margin(Margin::ZERO),
            );
        });
    ui.add_space(6.0);
}

pub(super) fn form_card(ui: &mut Ui, t: &Theme, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.border_strong))
        .corner_radius(14)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(font_medium(15.0)).color(t.text));
            ui.add_space(4.0);
            add(ui);
        });
}

// ---------------------------------------------------------------------------
// Plugins
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum ToolGroup {
    Subagent,
    Web,
    AgentLoop,
    Shell,
    Worktrees,
    Goals,
    Automation,
    Lsp,
}

impl ToolGroup {
    fn all() -> [ToolGroup; 8] {
        [
            ToolGroup::Subagent,
            ToolGroup::Web,
            ToolGroup::AgentLoop,
            ToolGroup::Shell,
            ToolGroup::Worktrees,
            ToolGroup::Goals,
            ToolGroup::Automation,
            ToolGroup::Lsp,
        ]
    }

    fn experimental(self) -> bool {
        matches!(
            self,
            ToolGroup::Worktrees | ToolGroup::Goals | ToolGroup::Automation | ToolGroup::Lsp
        )
    }

    fn title(self) -> &'static str {
        match self {
            ToolGroup::Subagent => "Subagent",
            ToolGroup::Web => "Web search and fetch",
            ToolGroup::AgentLoop => "Agent loop",
            ToolGroup::Shell => "Shell",
            ToolGroup::Worktrees => "Git worktrees",
            ToolGroup::Goals => "Goals, teams & todos",
            ToolGroup::Automation => "Automation & code plans",
            ToolGroup::Lsp => "LSP & documents",
        }
    }

    fn description(self) -> &'static str {
        match self {
            ToolGroup::Subagent => {
                "Fork subagents, set recursion depth, models and wait/cancel controls."
            }
            ToolGroup::Web => "Choose the providers web search and web fetch use.",
            ToolGroup::AgentLoop => {
                "Control how the agent dispatches workflows, Ralph loops and sandboxed code."
            }
            ToolGroup::Shell => "Limit how long each command may run and how much it may output.",
            ToolGroup::Worktrees => {
                "Generate branch names and run isolated changes in git worktrees."
            }
            ToolGroup::Goals => {
                "Persistent goals, continuation rounds and the shared team task board."
            }
            ToolGroup::Automation => {
                "Scheduled prompts/tools, code plans and the open_code_plan hotkey action."
            }
            ToolGroup::Lsp => "Language-server queries and document conversion/rendering tools.",
        }
    }

    fn matches(self, name: &str) -> bool {
        match self {
            ToolGroup::Subagent => {
                name.starts_with("agent_")
                    || matches!(
                        name,
                        "subagent"
                            | "list_agents"
                            | "wait_agent"
                            | "interrupt_agent"
                            | "list_subagent_models"
                    )
            }
            ToolGroup::Web => matches!(name, "web_search" | "web_fetch"),
            ToolGroup::AgentLoop => {
                matches!(name, "ralph" | "workflow" | "run_code" | "gateway_chat")
            }
            ToolGroup::Shell => {
                matches!(
                    name,
                    "bash" | "run_command" | "job_list" | "job_output" | "job_kill"
                ) || name.starts_with("terminal_")
            }
            ToolGroup::Worktrees => matches!(name, "enter_worktree" | "exit_worktree"),
            ToolGroup::Goals => {
                matches!(
                    name,
                    "create_goal"
                        | "get_goal"
                        | "update_goal"
                        | "todo_write"
                        | "team_task_create"
                        | "team_task_get"
                        | "team_task_list"
                        | "team_task_update"
                )
            }
            ToolGroup::Automation => {
                name.starts_with("schedule_")
                    || matches!(name, "open_code_plan" | "code_plan_get" | "code_plan_list")
            }
            ToolGroup::Lsp => {
                matches!(
                    name,
                    "lsp"
                        | "load_workspace_dependencies"
                        | "document_convert"
                        | "document_recalculate"
                        | "document_render"
                )
            }
        }
    }
}

fn connector_dialog_ui(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let mode = app.connector_dialog.clone().unwrap_or_else(|| "add".into());
    let title = match mode.as_str() {
        "import" => "Import MCP server",
        "custom" => "Custom MCP server",
        "edit" => "Edit MCP connector",
        _ => "Add MCP server",
    };
    ui.add_space(10.0);
    let mut cancel = false;
    let mut submit = false;
    form_card(ui, t, title, |ui| {
        if mode == "import" {
            ui.label(
                RichText::new("Paste JSON from Claude Desktop (`mcpServers`), OpenCode (`mcp` with local/remote entries) or a Harness connectors array.")
                    .font(font_regular(12.0))
                    .color(t.text2),
            );
            ui.add_space(4.0);
            labeled_multiline(
                ui,
                t,
                "MCP server JSON",
                &mut app.connector_import_text,
                "{ \"mcpServers\": { ... } }",
                6,
                620.0,
            );
            if !app.connector_form_error.is_empty() {
                ui.label(
                    RichText::new(&app.connector_form_error)
                        .font(font_regular(12.0))
                        .color(t.danger),
                );
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                if button(ui, t, "Import & connect", Some(Icon::Plus), true).clicked() {
                    submit = true;
                }
                if button(ui, t, "Cancel", None, false).clicked() {
                    cancel = true;
                }
            });
            return;
        }
        if mode == "custom" {
            ui.label(
                RichText::new("Start from a preset template or configure your own server below.")
                    .font(font_regular(12.0))
                    .color(t.text2),
            );
            ui.add_space(4.0);
            let catalog = crate::connectors::connector_catalog();
            let mut picked: Option<Value> = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for item in &catalog {
                    let title = item
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("Preset");
                    if selectable_pill(ui, t, title, false) {
                        picked = Some(item.clone());
                    }
                }
            });
            if let Some(item) = picked {
                app.fill_connector_preset(&item);
            }
            ui.add_space(8.0);
        }
        let is_edit = mode == "edit";
        let field_w = 520.0;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Name")
                        .font(font_regular(12.0))
                        .color(t.text2),
                );
                ui.add_space(2.0);
                if is_edit {
                    ui.label(
                        RichText::new(&app.connector_form_name)
                            .font(font_mono(12.5))
                            .color(t.text),
                    );
                    ui.add_space(10.0);
                } else {
                    text_field(ui, t, &mut app.connector_form_name, "github", field_w);
                    ui.add_space(6.0);
                }
                labeled_input(
                    ui,
                    t,
                    "Description",
                    &mut app.connector_form_description,
                    "What this connector provides",
                    field_w,
                );
                ui.label(
                    RichText::new("Transport")
                        .font(font_regular(12.0))
                        .color(t.text2),
                );
                ui.add_space(2.0);
                let t_idx = if app.connector_form_transport == "http" {
                    1
                } else {
                    0
                };
                if let Some(sel) = segmented(
                    ui,
                    t,
                    &["stdio (local command)", "http (remote URL)"],
                    t_idx,
                ) {
                    app.connector_form_transport = if sel == 1 {
                        "http".into()
                    } else {
                        "stdio".into()
                    };
                }
                ui.add_space(6.0);
                if app.connector_form_transport == "http" {
                    labeled_input(
                        ui,
                        t,
                        "Endpoint URL",
                        &mut app.connector_form_url,
                        "http://127.0.0.1:9000/mcp",
                        field_w,
                    );
                    labeled_input(
                        ui,
                        t,
                        "Bearer token (optional)",
                        &mut app.connector_form_token,
                        "secret token",
                        field_w,
                    );
                } else {
                    labeled_input(
                        ui,
                        t,
                        "Command",
                        &mut app.connector_form_command,
                        "npx",
                        field_w,
                    );
                    labeled_input(
                        ui,
                        t,
                        "Arguments",
                        &mut app.connector_form_args,
                        "-y @modelcontextprotocol/server-filesystem .",
                        field_w,
                    );
                    labeled_multiline(
                        ui,
                        t,
                        "Environment (KEY=VALUE per line)",
                        &mut app.connector_form_env,
                        "GITHUB_PERSONAL_ACCESS_TOKEN=...",
                        2,
                        field_w,
                    );
                }
                ui.horizontal(|ui| {
                    if toggle_switch(ui, t, app.connector_form_enabled).clicked() {
                        app.connector_form_enabled = !app.connector_form_enabled;
                    }
                    ui.label(
                        RichText::new("Enabled")
                            .font(font_regular(12.5))
                            .color(t.text2),
                    );
                });
                if !app.connector_form_error.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&app.connector_form_error)
                            .font(font_regular(12.0))
                            .color(t.danger),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if button(ui, t, "Save & connect", Some(Icon::Plus), true).clicked() {
                        submit = true;
                    }
                    if button(ui, t, "Cancel", None, false).clicked() {
                        cancel = true;
                    }
                });
            });
        });
    });
    if submit {
        app.submit_connector_form(ctx);
    }
    if cancel {
        app.connector_dialog = None;
        app.connector_form_error.clear();
    }
}

fn builtin_plugin_row(
    ui: &mut Ui,
    ctx: &egui::Context,
    t: &Theme,
    index: usize,
    title: &str,
    desc: &str,
    hint: &str,
    experimental: bool,
    enabled: bool,
    tool_count: usize,
) -> bool {
    let (row_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), Sense::hover());
    let p = ui.painter();
    let tile = Rect::from_center_size(
        pos2(row_rect.left() + 26.0, row_rect.center().y),
        vec2(48.0, 48.0),
    );
    let bg = if t.dark {
        match index % 4 {
            0 => Color32::from_rgb(0x1b, 0x36, 0x32),
            1 => Color32::from_rgb(0x17, 0x33, 0x32),
            2 => Color32::from_rgb(0x28, 0x25, 0x42),
            _ => Color32::from_rgb(0x1c, 0x2c, 0x46),
        }
    } else {
        match index % 4 {
            0 => Color32::from_rgb(0xe7, 0xf7, 0xf2),
            1 => Color32::from_rgb(0xe2, 0xf5, 0xf3),
            2 => Color32::from_rgb(0xec, 0xe9, 0xfd),
            _ => Color32::from_rgb(0xe4, 0xee, 0xfd),
        }
    };
    p.rect_filled(tile, CornerRadius::same(12), bg);
    paint_builtin_tile(p, tile, index % 4);
    let tx = row_rect.left() + 64.0;
    p.text(
        pos2(tx, row_rect.top() + 19.0),
        Align2::LEFT_CENTER,
        title,
        font_medium(14.5),
        t.text,
    );
    if experimental {
        let g = ctx
            .fonts(|f| f.layout_no_wrap("EXPERIMENTAL".to_owned(), font_bold(8.5), t.accent_text));
        let title_w = ctx
            .fonts(|f| f.layout_no_wrap(title.to_owned(), font_medium(14.5), t.text))
            .size()
            .x;
        let brect = Rect::from_min_size(
            pos2(tx + 8.0 + title_w, row_rect.top() + 13.0),
            g.size() + vec2(10.0, 5.0),
        );
        p.rect_filled(brect, CornerRadius::same(5), t.accent_soft);
        p.galley(brect.min + vec2(5.0, 2.5), g, t.accent_text);
    }
    paint_elided(
        p,
        Rect::from_min_max(
            pos2(tx, row_rect.top() + 32.0),
            pos2(row_rect.right() - 140.0, row_rect.top() + 50.0),
        ),
        desc,
        font_regular(12.5),
        t.text2,
        ctx,
    );
    paint_elided(
        p,
        Rect::from_min_max(
            pos2(tx, row_rect.top() + 51.0),
            pos2(row_rect.right() - 140.0, row_rect.top() + 68.0),
        ),
        hint,
        font_regular(11.0),
        if tool_count == 0 { t.warn } else { t.text3 },
        ctx,
    );
    let toggle_rect = Rect::from_center_size(
        pos2(row_rect.right() - 28.0, row_rect.center().y),
        vec2(36.0, 20.0),
    );
    let resp = switch_at(
        ui,
        ui.id().with(("builtin-plugin-toggle", title)),
        toggle_rect,
        t,
        enabled,
    );
    resp.clicked()
}

pub fn plugins_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    page_scroll(ui, t, "plugins", |ui| {
        let plugins_json = app.runtime.plugins.list();
        let installed: Vec<Value> = plugins_json
            .iter()
            .filter(|p| {
                p.get("origin")
                    .and_then(Value::as_str)
                    .map(|o| o != "builtin")
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        let commands = app.runtime.plugins.commands();
        let tool_names = app.tool_names.clone();

        let mut refresh_clicked = false;
        let mut add_clicked = false;
        let mut add_rect = Rect::NOTHING;

        let count = installed.len();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Plugins")
                        .font(font_medium(22.0))
                        .color(t.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Install, enable, and configure plugins")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = "Add plugin";
                let g = ui.painter().layout_no_wrap(
                    label.to_owned(),
                    font_medium(13.0),
                    t.btn_primary_fg,
                );
                let total_w = g.size().x + 16.0 + 34.0 + 28.0;
                let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 34.0), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                let fill = if resp.hovered() {
                    t.btn_primary_hover
                } else {
                    t.btn_primary_bg
                };
                p.rect_filled(rect, CornerRadius::same(10), fill);
                p.line_segment(
                    [
                        pos2(rect.right() - 28.0, rect.top() + 7.0),
                        pos2(rect.right() - 28.0, rect.bottom() - 7.0),
                    ],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(128, 128, 128, 90)),
                );
                paint_icon(
                    p,
                    Rect::from_center_size(
                        pos2(rect.left() + 18.0, rect.center().y),
                        vec2(14.0, 14.0),
                    ),
                    Icon::Plus,
                    t.btn_primary_fg,
                    1.7,
                );
                p.text(
                    pos2(rect.left() + 32.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    font_medium(13.0),
                    t.btn_primary_fg,
                );
                paint_icon(
                    p,
                    Rect::from_center_size(
                        pos2(rect.right() - 14.0, rect.center().y),
                        vec2(12.0, 12.0),
                    ),
                    Icon::ChevronDown,
                    t.btn_primary_fg,
                    1.6,
                );
                if resp.clicked() {
                    add_clicked = true;
                }
                add_rect = rect;
                ui.add_space(8.0);
                if button(ui, t, "Refresh", Some(Icon::Refresh), false).clicked() {
                    refresh_clicked = true;
                }
            });
        });

        ui.add_space(18.0);
        if let Some(sel) = segmented(
            ui,
            t,
            &["Installed", "Connectors", "Discover"],
            app.plugins_tab as usize,
        ) {
            app.plugins_tab = match sel {
                0 => PluginsTab::Installed,
                1 => PluginsTab::Connectors,
                _ => PluginsTab::Discover,
            };
        }

        match app.plugins_tab {
            PluginsTab::Installed => {
                let mut group_toggles: Vec<(Vec<String>, bool)> = Vec::new();
                for experimental_section in [false, true] {
                    if experimental_section {
                        section_caption(ui, t, "Experimental plugins");
                        ui.label(
                            RichText::new("Optional capabilities you can turn on or off at any time. Disabled plugins are hidden from agents, chat and MCP clients while staying installed.")
                                .font(font_regular(12.0))
                                .color(t.text3),
                        );
                        ui.add_space(6.0);
                    } else {
                        section_caption(ui, t, "Built-in plugin settings");
                    }
                    for (i, group) in ToolGroup::all().into_iter().enumerate() {
                        if group.experimental() != experimental_section {
                            continue;
                        }
                        let present: Vec<String> = tool_names
                            .iter()
                            .filter(|n| group.matches(n))
                            .cloned()
                            .collect();
                        let enabled_count = present
                            .iter()
                            .filter(|n| app.runtime.registry.is_enabled(n))
                            .count();
                        let enabled = enabled_count > 0;
                        let hint = match group {
                            ToolGroup::Subagent => format!(
                                "{} available · program {} · timeout {}s",
                                present.len(),
                                app.runtime.config.agents.program,
                                app.runtime.config.agents.timeout_secs
                            ),
                            ToolGroup::Web => format!(
                                "{} available · provider {} · timeout {}s",
                                present.len(),
                                app.runtime
                                    .config
                                    .web
                                    .provider
                                    .clone()
                                    .unwrap_or_else(|| "auto".into()),
                                app.runtime.config.web.timeout_secs
                            ),
                            ToolGroup::AgentLoop => format!(
                                "{} available · max steps {} · model {}",
                                present.len(),
                                app.runtime.config.harness.max_steps,
                                app.chat_model
                            ),
                            ToolGroup::Shell => format!(
                                "{} available · shell tool {}",
                                present.len(),
                                if app.runtime.config.shell_enabled {
                                    "enabled"
                                } else {
                                    "disabled in config"
                                }
                            ),
                            _ => format!(
                                "{} tool(s) available · {}/{} enabled",
                                present.len(),
                                enabled_count,
                                present.len()
                            ),
                        };
                        if builtin_plugin_row(
                            ui,
                            ctx,
                            t,
                            i,
                            group.title(),
                            group.description(),
                            &hint,
                            group.experimental(),
                            enabled,
                            present.len(),
                        ) {
                            group_toggles.push((present.clone(), !enabled));
                        }
                        ui.add_space(4.0);
                    }
                }
                for (names, enable) in group_toggles {
                    let mut changed = 0usize;
                    for name in names {
                        if app.runtime.registry.contains(&name)
                            && app.runtime.registry.set_enabled(&name, enable).is_ok()
                        {
                            changed += 1;
                        }
                    }
                    app.status = format!(
                        "{} {} tool(s)",
                        if enable { "Enabled" } else { "Disabled" },
                        changed
                    );
                }

                section_caption(ui, t, &format!("Installed plugins ({count})"));
                if installed.is_empty() {
                    egui::Frame::new()
                        .fill(t.card_soft)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::same(22))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("No local plugins installed yet")
                                        .font(font_medium(14.0))
                                        .color(t.text),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Add a plugin folder containing plugin.json, or install a bundled plugin from Discover. Plugins can contribute tools, skills and slash commands.")
                                        .font(font_regular(12.5))
                                        .color(t.text2),
                                );
                            });
                        });
                } else {
                    let mut toggle_plugin: Option<(String, bool)> = None;
                    let mut remove_plugin: Option<String> = None;
                    for p in &installed {
                        let name = p
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("plugin")
                            .to_string();
                        let id = p
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let version = p
                            .get("version")
                            .and_then(Value::as_str)
                            .unwrap_or("0.0.0")
                            .to_string();
                        let desc = p
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let origin = p
                            .get("origin")
                            .and_then(Value::as_str)
                            .unwrap_or("local")
                            .to_string();
                        let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                        let active = p.get("active").and_then(Value::as_bool).unwrap_or(false);
                        let tools: Vec<String> = p
                            .get("tools")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let skills: Vec<String> = p
                            .get("skills")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let cmds: Vec<String> = p
                            .get("commands")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let directory = p
                            .get("directory")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();

                        egui::Frame::new()
                            .fill(t.card)
                            .stroke(Stroke::new(1.0, t.border))
                            .corner_radius(12)
                            .inner_margin(Margin::symmetric(14, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&name)
                                                    .font(font_medium(14.0))
                                                    .color(t.text),
                                            );
                                            ui.label(
                                                RichText::new(format!("v{version}"))
                                                    .font(font_regular(11.5))
                                                    .color(t.text3),
                                            );
                                            chip(ui, t, &origin);
                                            if enabled && active {
                                                chip(ui, t, "active");
                                            }
                                            if !id.is_empty() {
                                                ui.label(
                                                    RichText::new(format!("/{id}"))
                                                        .font(font_mono(11.0))
                                                        .color(t.text3),
                                                );
                                            }
                                        });
                                        if !desc.is_empty() {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(&desc)
                                                    .font(font_regular(12.5))
                                                    .color(t.text2),
                                            );
                                        }
                                        if !tools.is_empty()
                                            || !skills.is_empty()
                                            || !cmds.is_empty()
                                        {
                                            ui.add_space(6.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                for tname in &tools {
                                                    chip(ui, t, tname);
                                                }
                                                for s in &skills {
                                                    chip(ui, t, &format!("/{s}"));
                                                }
                                                for c in &cmds {
                                                    chip(ui, t, &format!("/{c}"));
                                                }
                                            });
                                        }
                                        if !directory.is_empty()
                                            && tools.is_empty()
                                            && skills.is_empty()
                                            && cmds.is_empty()
                                        {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(&directory)
                                                    .font(font_mono(11.0))
                                                    .color(t.text3),
                                            );
                                        }
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if toggle_switch(ui, t, enabled).clicked() {
                                            toggle_plugin = Some((id.clone(), !enabled));
                                        }
                                        if origin.contains("installed")
                                            && button(ui, t, "Remove", None, false).clicked()
                                        {
                                            remove_plugin = Some(id.clone());
                                        }
                                    });
                                });
                            });
                        ui.add_space(8.0);
                    }
                    if let Some((id, en)) = toggle_plugin {
                        match app.runtime.plugins.set_enabled(&id, en) {
                            Ok(_) => {
                                app.runtime
                                    .plugins
                                    .apply(&app.runtime.registry, &app.runtime.skills);
                                app.tool_names = app.runtime.registry.all_names();
                                app.status = format!(
                                    "Plugin {id} {}",
                                    if en { "enabled" } else { "disabled" }
                                );
                            }
                            Err(e) => app.status = format!("Could not update plugin: {e:#}"),
                        }
                    }
                    if let Some(id) = remove_plugin {
                        match app.runtime.plugins.remove_bundle(&id) {
                            Ok(_) => {
                                app.runtime
                                    .plugins
                                    .apply(&app.runtime.registry, &app.runtime.skills);
                                app.tool_names = app.runtime.registry.all_names();
                                app.status = format!("Removed plugin {id}");
                            }
                            Err(e) => app.status = format!("Could not remove plugin: {e:#}"),
                        }
                    }
                }

                if !commands.is_empty() {
                    section_caption(ui, t, "Plugin commands");
                    egui::Frame::new()
                        .fill(t.card)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for (name, (def, plugin)) in commands.iter() {
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 36.0),
                                    Sense::click(),
                                );
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                let p = ui.painter();
                                if resp.hovered() {
                                    p.rect_filled(rect, CornerRadius::same(8), t.row_hover);
                                }
                                p.text(
                                    pos2(rect.left() + 10.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    format!("/{name}"),
                                    font_mono(12.5),
                                    t.accent_text,
                                );
                                paint_elided(
                                    p,
                                    Rect::from_min_max(
                                        pos2(rect.left() + 140.0, rect.top()),
                                        pos2(rect.right() - 110.0, rect.bottom()),
                                    ),
                                    def.description.as_str(),
                                    font_regular(12.5),
                                    t.text2,
                                    ui.ctx(),
                                );
                                p.text(
                                    pos2(rect.right() - 10.0, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    plugin,
                                    font_regular(11.5),
                                    t.text3,
                                );
                                if resp.clicked() {
                                    if app.new_session() {
                                        app.chat_input = format!("/{name} ");
                                    }
                                    app.popover = Popover::None;
                                }
                            }
                        });
                }
            }
            PluginsTab::Connectors => {
                let rows = app.runtime.connectors.list();
                let mut open_dialog: Option<&'static str> = None;
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if button(ui, t, "Add MCP", Some(Icon::Plus), true).clicked() {
                        open_dialog = Some("add");
                    }
                    if button(ui, t, "Import MCP server", Some(Icon::ArrowUp), false).clicked() {
                        open_dialog = Some("import");
                    }
                    if button(ui, t, "Custom MCP", Some(Icon::Wrench), false).clicked() {
                        open_dialog = Some("custom");
                    }
                });
                if let Some(mode) = open_dialog {
                    app.open_connector_dialog(mode);
                }
                if app.connector_dialog.is_some() {
                    connector_dialog_ui(app, ui, ctx, t);
                }

                section_caption(ui, t, &format!("Connected MCP servers ({})", rows.len()));
                if rows.is_empty() {
                    egui::Frame::new()
                        .fill(t.card_soft)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::same(22))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("No custom MCP connectors yet").font(font_medium(14.0)).color(t.text));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Use Add MCP for a stdio command or HTTP endpoint, Import MCP server for Claude Desktop / OpenCode JSON, or Custom MCP for preset templates. Changes sync immediately with the tool registry and /mcp in the CLI.")
                                        .font(font_regular(12.5))
                                        .color(t.text2),
                                );
                            });
                        });
                }
                let mut toggle: Option<(String, bool)> = None;
                let mut reconnect: Option<String> = None;
                let mut edit_row: Option<Value> = None;
                let mut remove: Option<String> = None;
                for row in &rows {
                    let name = row["name"].as_str().unwrap_or("connector").to_string();
                    let description = row["description"].as_str().unwrap_or("").to_string();
                    let transport = row["transport"].as_str().unwrap_or("stdio").to_string();
                    let enabled = row["enabled"].as_bool().unwrap_or(true);
                    let connected = row["connected"].as_bool().unwrap_or(false);
                    let tool_count = row["tool_count"].as_u64().unwrap_or(0);
                    let error = row["error"].as_str().map(str::to_string);
                    let endpoint = if transport == "http" {
                        row["url"].as_str().unwrap_or("").to_string()
                    } else {
                        let args = row["args"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                            .unwrap_or_default();
                        format!("{} {}", row["command"].as_str().unwrap_or(""), args)
                            .trim()
                            .to_string()
                    };
                    let tools: Vec<String> = row["tools"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    egui::Frame::new()
                        .fill(t.card)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&name)
                                                .font(font_medium(14.0))
                                                .color(t.text),
                                        );
                                        chip(ui, t, &transport);
                                        let status_label = if connected {
                                            format!("connected · {} tools", tool_count)
                                        } else if !enabled {
                                            "disabled".to_string()
                                        } else {
                                            "not connected".to_string()
                                        };
                                        chip(ui, t, &status_label);
                                    });
                                    if !description.trim().is_empty() {
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(&description)
                                                .font(font_regular(12.5))
                                                .color(t.text2),
                                        );
                                    }
                                    if !endpoint.is_empty() {
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(truncate(&endpoint, 140))
                                                .font(font_mono(11.0))
                                                .color(t.text3),
                                        );
                                    }
                                    if !tools.is_empty() {
                                        ui.add_space(5.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            for tool in tools.iter().take(10) {
                                                chip(ui, t, tool);
                                            }
                                            if tools.len() > 10 {
                                                chip(ui, t, &format!("+{} more", tools.len() - 10));
                                            }
                                        });
                                    }
                                    if let Some(err) = error.as_ref().filter(|e| {
                                        !e.trim().is_empty() && e.as_str() != "disabled"
                                    }) {
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(truncate(err, 240))
                                                .font(font_regular(11.5))
                                                .color(t.warn),
                                        );
                                    }
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if toggle_switch(ui, t, enabled).clicked() {
                                        toggle = Some((name.clone(), !enabled));
                                    }
                                    if button(ui, t, "Delete", None, false).clicked() {
                                        remove = Some(name.clone());
                                    }
                                    if button(ui, t, "Edit", None, false).clicked() {
                                        edit_row = Some(row.clone());
                                    }
                                    if connected
                                        && button(ui, t, "Reconnect", Some(Icon::Refresh), false)
                                            .clicked()
                                    {
                                        reconnect = Some(name.clone());
                                    }
                                });
                            });
                        });
                    ui.add_space(8.0);
                }
                if let Some((name, enabled)) = toggle {
                    app.toggle_connector(&name, enabled, ctx);
                }
                if let Some(name) = reconnect {
                    app.spawn_connector_connect(name, ctx);
                }
                if let Some(row) = edit_row {
                    app.edit_connector_form(&row);
                }
                if let Some(name) = remove {
                    app.remove_connector(&name);
                }

                section_caption(ui, t, "Built-in connector");
                let ff = app.runtime.freefall_status();
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Freefall bridge")
                                    .font(font_medium(14.0))
                                    .color(t.text),
                            );
                            chip(ui, t, if ff.connected { "connected" } else { "offline" });
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Transport: {} · {} tools registered",
                                ff.transport, ff.tool_count
                            ))
                            .font(font_regular(12.5))
                            .color(t.text2),
                        );
                        if let Some(err) = &ff.error {
                            ui.label(RichText::new(err).font(font_regular(12.0)).color(t.warn));
                        }
                        ui.add_space(8.0);
                        if button_enabled(
                            ui,
                            t,
                            if app.freefall_busy {
                                "Connecting..."
                            } else {
                                "Reconnect"
                            },
                            Some(Icon::Refresh),
                            true,
                            !app.freefall_busy,
                        )
                        .clicked()
                        {
                            app.reconnect_freefall(ctx);
                        }
                    });
            }
            PluginsTab::Discover => {
                let mut install: Option<String> = None;
                let mut remove: Option<String> = None;
                let mut add_market_index = false;
                section_caption(ui, t, "Built-in plugin catalog");
                ui.label(
                    RichText::new("Curated bundles install locally with one click — no network required. Installed bundles appear under Installed and can be enabled, disabled or removed.")
                        .font(font_regular(12.0))
                        .color(t.text3),
                );
                ui.add_space(8.0);
                let catalog = app.runtime.plugins.builtin_catalog();
                for entry in &catalog {
                    let key = entry["key"].as_str().unwrap_or("").to_string();
                    let title = entry["title"].as_str().unwrap_or("Plugin").to_string();
                    let description = entry["description"].as_str().unwrap_or("").to_string();
                    let version = entry["version"].as_str().unwrap_or("1.0.0").to_string();
                    let is_installed = entry["installed"].as_bool().unwrap_or(false);
                    let cmds: Vec<String> = entry["commands"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let tags: Vec<String> = entry["tags"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    egui::Frame::new()
                        .fill(t.card)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&title)
                                                .font(font_medium(14.0))
                                                .color(t.text),
                                        );
                                        ui.label(
                                            RichText::new(format!("v{version}"))
                                                .font(font_regular(11.0))
                                                .color(t.text3),
                                        );
                                        for tag in tags.iter().take(3) {
                                            chip(ui, t, tag);
                                        }
                                    });
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(&description)
                                            .font(font_regular(12.5))
                                            .color(t.text2),
                                    );
                                    if !cmds.is_empty() {
                                        ui.add_space(5.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            for cmd in &cmds {
                                                chip(ui, t, &format!("/{cmd}"));
                                            }
                                        });
                                    }
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if is_installed {
                                        if button(ui, t, "Remove", None, false).clicked() {
                                            remove = Some(key.clone());
                                        }
                                        chip(ui, t, "installed");
                                    } else if button(ui, t, "Install", Some(Icon::Plus), true)
                                        .clicked()
                                    {
                                        install = Some(key.clone());
                                    }
                                });
                            });
                        });
                    ui.add_space(8.0);
                }
                if let Some(key) = install {
                    match app.runtime.plugins.install_catalog_entry(&key, true) {
                        Ok(v) => {
                            app.runtime
                                .plugins
                                .apply(&app.runtime.registry, &app.runtime.skills);
                            app.tool_names = app.runtime.registry.all_names();
                            app.status = format!(
                                "Installed plugin {} ({})",
                                v.get("title").and_then(Value::as_str).unwrap_or(&key),
                                v.get("version").and_then(Value::as_str).unwrap_or("1.0.0")
                            );
                        }
                        Err(e) => app.status = format!("Could not install plugin: {e:#}"),
                    }
                }
                if let Some(key) = remove {
                    match app.runtime.plugins.remove_bundle(&key) {
                        Ok(_) => {
                            app.runtime
                                .plugins
                                .apply(&app.runtime.registry, &app.runtime.skills);
                            app.tool_names = app.runtime.registry.all_names();
                            app.status = format!("Removed plugin {key}");
                        }
                        Err(e) => app.status = format!("Could not remove plugin: {e:#}"),
                    }
                }

                section_caption(ui, t, "Marketplace indexes");
                let indexes = app.runtime.plugins.market_indexes();
                egui::Frame::new()
                    .fill(t.card_soft)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if indexes.is_empty() {
                            ui.label(RichText::new("No marketplace indexes configured").font(font_medium(13.5)).color(t.text));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Add `market_indexes` to the plugins section of your config to browse remote bundles. Agents can also call the `plugin_market` tool.")
                                    .font(font_regular(12.5))
                                    .color(t.text2),
                            );
                        } else {
                            for idx in &indexes {
                                ui.label(
                                    RichText::new(idx.get("title").and_then(Value::as_str).unwrap_or("Index"))
                                        .font(font_medium(13.5))
                                        .color(t.text),
                                );
                                ui.label(
                                    RichText::new(idx.get("url").and_then(Value::as_str).unwrap_or(""))
                                        .font(font_mono(11.5))
                                        .color(t.text3),
                                );
                                ui.add_space(6.0);
                            }
                        }
                        ui.add_space(8.0);
                        hairline(ui, t);
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Add marketplace index")
                                .font(font_medium(13.0))
                                .color(t.text),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            text_field(
                                ui,
                                t,
                                &mut app.market_index_input,
                                "https://example.com/plugins/index.json or /path/to/index.json",
                                420.0,
                            );
                            ui.add_space(6.0);
                            if button(ui, t, "Add index", Some(Icon::Plus), false).clicked() {
                                add_market_index = true;
                            }
                        });
                    });
                if add_market_index {
                    let target = app.market_index_input.trim().to_string();
                    if target.is_empty() {
                        app.status = "Enter a marketplace index URL or path".into();
                    } else if app
                        .runtime
                        .config
                        .plugins
                        .market_indexes
                        .iter()
                        .any(|i| i == &target)
                    {
                        app.status = "Marketplace index already configured".into();
                    } else {
                        app.runtime
                            .config
                            .plugins
                            .market_indexes
                            .push(target.clone());
                        app.runtime
                            .plugins
                            .set_market_indexes(app.runtime.config.plugins.market_indexes.clone());
                        match app.persist_config() {
                            Ok(path) => {
                                app.status = format!(
                                    "Added marketplace index {} (saved to {})",
                                    target,
                                    path.display()
                                );
                                app.market_index_input.clear();
                            }
                            Err(e) => {
                                app.status = format!("Index added, but saving config failed: {e:#}")
                            }
                        }
                    }
                }
            }
        }

        if refresh_clicked {
            app.tasks = app.runtime.scheduler.list();
            app.tool_names = app.runtime.registry.all_names();
            app.refresh();
            app.status = format!("Plugins refreshed ({} installed)", count);
        }
        if add_clicked {
            app.popover = Popover::PluginAdd;
            app.popover_anchor = add_rect;
            app.plugin_error.clear();
        }
    });
}

// ---------------------------------------------------------------------------
// Automation tasks
// ---------------------------------------------------------------------------

enum TemplateSchedule {
    Daily(&'static str),
    Weekly(&'static str, &'static str),
}

struct AutomationTemplate {
    key: &'static str,
    title: &'static str,
    description: &'static str,
    cadence: &'static str,
    prompt: &'static str,
    schedule: TemplateSchedule,
}

fn automation_templates() -> Vec<AutomationTemplate> {
    vec![
        AutomationTemplate {
            key: "weekly-review",
            title: "Weekly review",
            description: "Summarize commits, open tasks, TODOs and risks; produce priorities for next week.",
            cadence: "Weekly · Mon 09:00 UTC",
            prompt: "Review the week in this workspace: summarize recent commits and file changes, open TODOs and tasks, goal progress, and risks. Produce a concise weekly review with the top priorities for next week.",
            schedule: TemplateSchedule::Weekly("MO", "09:00"),
        },
        AutomationTemplate {
            key: "daily-brief",
            title: "Daily brief",
            description: "What changed since yesterday, open TODOs, goal progress and today's priorities.",
            cadence: "Daily · 08:00 UTC",
            prompt: "Create today's daily brief for this workspace: what changed since yesterday, open TODOs and failing checks, goal progress, and the top three priorities for today. Keep it short and actionable.",
            schedule: TemplateSchedule::Daily("08:00"),
        },
        AutomationTemplate {
            key: "issue-scan",
            title: "Issue scan",
            description: "Scan TODO/FIXME comments, failing tests and open issues; group findings by severity.",
            cadence: "Daily · 09:30 UTC",
            prompt: "Scan the workspace for TODO/FIXME/HACK comments, failing tests and obvious open issues. Group findings by severity with file paths and suggest the next concrete action for each.",
            schedule: TemplateSchedule::Daily("09:30"),
        },
        AutomationTemplate {
            key: "lockfile-check",
            title: "Lockfile capability check",
            description: "Check manifests and lockfiles for unexpected packages, version drift and risky dependencies.",
            cadence: "Weekly · Mon 10:00 UTC",
            prompt: "Check dependency manifests and lockfiles in this workspace (Cargo.toml/Cargo.lock, package.json/package-lock.json, pnpm-lock.yaml, pyproject.toml, go.mod, etc.) for leftover capability references, unexpected packages, outdated or risky dependencies and version drift. Report actionable fixes with file paths.",
            schedule: TemplateSchedule::Weekly("MO", "10:00"),
        },
        AutomationTemplate {
            key: "paper-research",
            title: "Topic & paper research",
            description: "Research a relevant topic or recent paper and deliver a cited structured summary.",
            cadence: "Weekly · Wed 08:00 UTC",
            prompt: "Research a notable recent paper or topic relevant to this workspace's domain (if unclear, propose three options first). Use web_search and web_fetch to gather primary sources, then deliver a structured summary with citations, methods, limitations and open questions.",
            schedule: TemplateSchedule::Weekly("WE", "08:00"),
        },
        AutomationTemplate {
            key: "benchmark-cleanup",
            title: "Benchmark demo cleanup",
            description: "Find stale generated benchmark/demo artifacts and propose safe cleanup.",
            cadence: "Weekly · Fri 16:00 UTC",
            prompt: "Clean up benchmark and demo artifacts in this workspace: identify stale generated files, temporary scripts, screenshots and demo outputs, verify whether they are tracked, propose safe deletions and summarize what was kept and why.",
            schedule: TemplateSchedule::Weekly("FR", "16:00"),
        },
        AutomationTemplate {
            key: "weather",
            title: "Weather",
            description: "Daily forecast summary with practical advice for the day.",
            cadence: "Daily · 07:30 UTC",
            prompt: "Fetch and summarize the weather forecast for the configured location (use the user's city from workspace notes, defaulting to a sensible local region if unknown) for today and tomorrow, including temperature range, precipitation chance and practical advice.",
            schedule: TemplateSchedule::Daily("07:30"),
        },
        AutomationTemplate {
            key: "travel",
            title: "Travel",
            description: "Travel brief with itinerary reminders, weather and packing essentials.",
            cadence: "Weekly · Sun 18:00 UTC",
            prompt: "Prepare a travel brief for any upcoming trip mentioned in workspace notes or the user's recent conversations. Summarize destination and dates if known, weather, packing essentials, itinerary considerations and booked-item reminders. If no trip is known, list what details you need.",
            schedule: TemplateSchedule::Weekly("SU", "18:00"),
        },
        AutomationTemplate {
            key: "weekly-workout",
            title: "Weekly workout",
            description: "Balanced weekly strength, cardio, mobility and rest plan with progress check-in.",
            cadence: "Mon/Wed/Fri · 07:00 UTC",
            prompt: "Create a balanced workout check-in for today: suggest a session (strength, cardio, mobility or rest), track progress from workspace notes if present, and keep the plan realistic and encouraging.",
            schedule: TemplateSchedule::Weekly("MO,WE,FR", "07:00"),
        },
    ]
}

pub fn tasks_page(app: &mut IdeApp, ui: &mut Ui, _ctx: &egui::Context, t: &Theme) {
    page_scroll(ui, t, "tasks", |ui| {
        let mut new_clicked = false;
        let mut new_rect = Rect::NOTHING;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Automation tasks")
                        .font(font_medium(22.0))
                        .color(t.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Run agents and tools on a schedule or consume a workflow template",
                    )
                    .font(font_regular(13.0))
                    .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let resp = button(ui, t, "New task", Some(Icon::Plus), true);
                new_rect = resp.rect;
                if resp.clicked() {
                    new_clicked = true;
                }
            });
        });

        section_caption(ui, t, "Workflow templates");
        ui.label(
            RichText::new("One-click automations that run as chat prompts on a schedule. Add one and it appears under Scheduled tasks where you can pause, resume, run now or delete it.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(8.0);
        let templates = automation_templates();
        let mut add_template: Option<&AutomationTemplate> = None;
        let cols = if ui.available_width() >= 860.0 { 3 } else { 2 };
        for row in templates.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let card_w =
                    (ui.available_width() - 10.0 * (cols as f32 - 1.0)) / cols as f32 - 2.0;
                for tpl in row {
                    ui.allocate_ui_with_layout(
                        vec2(card_w, 158.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            egui::Frame::new()
                                .fill(t.card)
                                .stroke(Stroke::new(1.0, t.border))
                                .corner_radius(12)
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(card_w - 24.0);
                                    ui.label(
                                        RichText::new(tpl.title)
                                            .font(font_medium(13.5))
                                            .color(t.text),
                                    );
                                    ui.label(
                                        RichText::new(tpl.cadence)
                                            .font(font_regular(10.5))
                                            .color(t.accent_text),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tpl.description)
                                                .font(font_regular(11.5))
                                                .color(t.text2),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(8.0);
                                    if button(ui, t, "Add workflow", Some(Icon::Plus), false)
                                        .clicked()
                                    {
                                        add_template = Some(tpl);
                                    }
                                });
                        },
                    );
                    let _ = tpl.key;
                }
            });
            ui.add_space(8.0);
        }
        if let Some(tpl) = add_template {
            let schedule = match tpl.schedule {
                TemplateSchedule::Daily(at) => {
                    crate::scheduled_tasks::Schedule::Daily { at: at.to_string() }
                }
                TemplateSchedule::Weekly(byday, time) => crate::scheduled_tasks::Schedule::Rrule {
                    expr: weekly_rrule(byday, time),
                },
            };
            let now = chrono::Utc::now();
            let task = crate::scheduled_tasks::ScheduledTask {
                id: String::new(),
                name: tpl.title.to_string(),
                schedule,
                action: crate::scheduled_tasks::TaskAction::Agent {
                    prompt: tpl.prompt.to_string(),
                    agent: None,
                    model: None,
                },
                enabled: true,
                created_at: now,
                last_run: None,
                next_run: None,
                last_ok: None,
                last_output: None,
                run_count: 0,
                target: Some("new_once".into()),
                session_id: None,
                updated_at: None,
            };
            match app.runtime.scheduler.create(task) {
                Ok(task) => {
                    app.tasks = app.runtime.scheduler.list();
                    app.status = format!("Added automation workflow {}", task.name);
                }
                Err(e) => app.status = format!("Could not add workflow: {e:#}"),
            }
        }

        let tasks = app.tasks.clone();
        section_caption(ui, t, &format!("Scheduled tasks ({})", tasks.len()));
        if tasks.is_empty() {
            egui::Frame::new()
                .fill(t.card_soft)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No automation tasks yet").font(font_medium(14.0)).color(t.text));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Add a workflow template above or create a custom task with a prompt, schedule, delivery target and model.")
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                    });
                });
        } else {
            let mut delete_task: Option<String> = None;
            let mut run_task: Option<String> = None;
            let mut toggle_task: Option<(String, bool)> = None;
            for task in &tasks {
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&task.name)
                                            .font(font_medium(14.0))
                                            .color(t.text),
                                    );
                                    chip(ui, t, &task.schedule.describe());
                                    if !task.enabled {
                                        chip(ui, t, "paused");
                                    }
                                    if let Some(ok) = task.last_ok {
                                        chip(
                                            ui,
                                            t,
                                            if ok { "last run ok" } else { "last run failed" },
                                        );
                                    }
                                    if let Some(target) = &task.target {
                                        chip(ui, t, target);
                                    }
                                });
                                ui.add_space(3.0);
                                let detail = match &task.action {
                                    crate::scheduled_tasks::TaskAction::Agent {
                                        prompt,
                                        model,
                                        ..
                                    } => match model {
                                        Some(m) if !m.trim().is_empty() => {
                                            format!("[{m}] {prompt}")
                                        }
                                        _ => prompt.clone(),
                                    },
                                    crate::scheduled_tasks::TaskAction::Tool {
                                        tool,
                                        arguments,
                                    } => {
                                        format!("tool {tool} {arguments}")
                                    }
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(truncate(&detail, 220))
                                            .font(font_regular(12.5))
                                            .color(t.text2),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(4.0);
                                let next = task
                                    .next_run
                                    .map(|d| {
                                        d.with_timezone(&chrono::Local)
                                            .format("%b %d %H:%M")
                                            .to_string()
                                    })
                                    .unwrap_or_else(|| "—".into());
                                let last = task
                                    .last_run
                                    .map(|d| {
                                        d.with_timezone(&chrono::Local)
                                            .format("%b %d %H:%M")
                                            .to_string()
                                    })
                                    .unwrap_or_else(|| "never".into());
                                ui.label(
                                    RichText::new(format!(
                                        "next {next} · last {last} · {} runs · {}",
                                        task.run_count,
                                        truncate(&task.id, 12)
                                    ))
                                    .font(font_regular(11.5))
                                    .color(t.text3),
                                );
                                if let Some(out) = &task.last_output {
                                    if !out.trim().is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(truncate(
                                                &out.trim().replace('\n', " "),
                                                160,
                                            ))
                                            .font(font_mono(11.0))
                                            .color(t.text3),
                                        );
                                    }
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(ui, t, Icon::Trash, 28.0, Some(t.text3))
                                    .on_hover_text("Delete task")
                                    .clicked()
                                {
                                    delete_task = Some(task.id.clone());
                                }
                                if icon_button(ui, t, Icon::Play, 28.0, Some(t.text2))
                                    .on_hover_text("Run now")
                                    .clicked()
                                {
                                    run_task = Some(task.id.clone());
                                }
                                if toggle_switch(ui, t, task.enabled)
                                    .on_hover_text(if task.enabled {
                                        "Pause task"
                                    } else {
                                        "Resume task"
                                    })
                                    .clicked()
                                {
                                    toggle_task = Some((task.id.clone(), !task.enabled));
                                }
                            });
                        });
                    });
                ui.add_space(8.0);
            }
            if let Some(id) = delete_task {
                if let Some(task) = tasks.iter().find(|t| t.id == id) {
                    let _ = app.runtime.scheduler.delete(&id);
                    app.tasks = app.runtime.scheduler.list();
                    app.status = format!("Deleted task {}", task.name);
                }
            }
            if let Some(id) = run_task {
                if let Some(task) = tasks.iter().find(|t| t.id == id) {
                    match app.runtime.scheduler.run_now(&id) {
                        Ok(_) => {
                            app.tasks = app.runtime.scheduler.list();
                            app.status = format!("Ran task {}", task.name);
                        }
                        Err(e) => app.status = format!("Run failed: {e:#}"),
                    }
                }
            }
            if let Some((id, enabled)) = toggle_task {
                let _ = app.runtime.scheduler.set_enabled(&id, enabled);
                app.tasks = app.runtime.scheduler.list();
                app.status = format!("Task {}", if enabled { "resumed" } else { "paused" });
            }
        }

        if new_clicked {
            app.popover = Popover::TaskNew;
            app.popover_anchor = new_rect;
            app.task_error.clear();
        }
    });
}

// ---------------------------------------------------------------------------
// Code review (plans + git summary + review settings)
// ---------------------------------------------------------------------------

pub fn plans_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    if app.review_summary_loaded.is_none() {
        app.refresh_review_summary();
    }
    let plans = app.runtime.plans.list();
    app.plan_list = plans.clone();
    if app.plan.is_none() {
        app.plan = app.runtime.plans.current();
    }
    let hotkey = app.runtime.hotkey.display();
    let mut run_review = false;
    let mut run_security = false;
    let mut send_agent = false;
    let mut refresh_git = false;
    let mut save_prefs = false;
    page_scroll(ui, t, "plans", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Code review").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Review diffs with the chat agent or a forked subagent, or plan changes before editing")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("Plan hotkey {hotkey}")).font(font_regular(11.5)).color(t.text3));
            });
        });

        ui.add_space(16.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let col_w = (ui.available_width() - 12.0) / 2.0;
            ui.allocate_ui_with_layout(vec2(col_w, 10.0), Layout::top_down(Align::Min), |ui| {
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(col_w - 28.0);
                        ui.label(
                            RichText::new("Review settings")
                                .font(font_medium(14.0))
                                .color(t.text),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Model")
                                .font(font_regular(11.5))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let mut model_opts = app.models.clone();
                        if model_opts.is_empty() {
                            model_opts.push(app.chat_model.clone());
                        }
                        if !model_opts.contains(&app.review_model) {
                            model_opts.insert(0, app.review_model.clone());
                        }
                        if let Some(sel) = combo_string(
                            ui,
                            t,
                            "review-model-combo",
                            &app.review_model,
                            &model_opts,
                            col_w - 44.0,
                        ) {
                            app.review_model = sel;
                            save_prefs = true;
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Depth")
                                .font(font_regular(11.5))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let depth_idx = match app.review_depth.as_str() {
                            "Quick" => 0,
                            "Deep" => 2,
                            _ => 1,
                        };
                        if let Some(sel) =
                            segmented(ui, t, &["Quick", "Standard", "Deep"], depth_idx)
                        {
                            app.review_depth = ["Quick", "Standard", "Deep"][sel].to_string();
                            save_prefs = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if toggle_switch(ui, t, app.review_security).clicked() {
                                app.review_security = !app.review_security;
                                save_prefs = true;
                            }
                            ui.label(
                                RichText::new("Include security focus")
                                    .font(font_regular(12.0))
                                    .color(t.text2),
                            );
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if button_enabled(
                                ui,
                                t,
                                "Run code review",
                                Some(Icon::Play),
                                true,
                                !app.chat_busy,
                            )
                            .clicked()
                            {
                                run_review = true;
                            }
                            if button_enabled(
                                ui,
                                t,
                                "Security review",
                                Some(Icon::Sparkle),
                                false,
                                !app.chat_busy,
                            )
                            .clicked()
                            {
                                run_security = true;
                            }
                        });
                        ui.add_space(4.0);
                        if button(ui, t, "Send prompt to subagent", Some(Icon::Branch), false)
                            .clicked()
                        {
                            send_agent = true;
                        }
                    });
            });
            ui.allocate_ui_with_layout(vec2(col_w, 10.0), Layout::top_down(Align::Min), |ui| {
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(col_w - 28.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Changed files & git summary")
                                    .font(font_medium(14.0))
                                    .color(t.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if button(ui, t, "Refresh", Some(Icon::Refresh), false).clicked() {
                                    refresh_git = true;
                                }
                            });
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{} changed file(s) detected in {}",
                                app.review_changed_files.len(),
                                truncate(&app.runtime.workspace_root.display().to_string(), 46)
                            ))
                            .font(font_regular(11.5))
                            .color(t.text3),
                        );
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(t.code_bg)
                            .stroke(Stroke::new(1.0, t.border))
                            .corner_radius(10)
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ScrollArea::vertical()
                                    .id_salt("harness-review-git")
                                    .max_height(150.0)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let text = if app.review_summary.trim().is_empty() {
                                            "Refreshing git summary...".to_string()
                                        } else {
                                            truncate(app.review_summary.trim(), 4000)
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(text)
                                                    .font(font_mono(11.0))
                                                    .color(t.text2),
                                            )
                                            .selectable(true),
                                        );
                                    });
                            });
                        if !app.review_changed_files.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for f in app.review_changed_files.iter().take(12) {
                                    chip(ui, t, f);
                                }
                                if app.review_changed_files.len() > 12 {
                                    chip(
                                        ui,
                                        t,
                                        &format!("+{} more", app.review_changed_files.len() - 12),
                                    );
                                }
                            });
                        }
                    });
            });
        });

        ui.add_space(14.0);
        egui::Frame::new()
            .fill(t.card_soft)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 190.0).max(140.0);
                    text_field(
                        ui,
                        t,
                        &mut app.plan_topic,
                        "What should the plan cover? (optional)",
                        w,
                    );
                    if button(ui, t, "Open code plan", Some(Icon::Sparkle), true).clicked() {
                        app.trigger_open_code_plan();
                    }
                });
            });

        section_caption(ui, t, &format!("Plans ({})", plans.len()));
        if plans.is_empty() {
            ui.label(
                RichText::new("No code plans yet. Press the hotkey or describe a topic above to create one in .harness/plans.")
                    .font(font_regular(12.5))
                    .color(t.text2),
            );
        } else {
            let mut choose: Option<String> = None;
            for meta in &plans {
                let selected = app
                    .plan
                    .as_ref()
                    .map(|p| p.path == meta.path)
                    .unwrap_or(false);
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                if selected {
                    p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                } else if resp.hovered() {
                    p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                }
                paint_icon(
                    p,
                    Rect::from_center_size(
                        pos2(rect.left() + 20.0, rect.center().y),
                        vec2(16.0, 16.0),
                    ),
                    Icon::Branch,
                    t.text2,
                    1.4,
                );
                paint_elided(
                    p,
                    Rect::from_min_max(
                        pos2(rect.left() + 38.0, rect.top()),
                        pos2(rect.right() - 180.0, rect.bottom()),
                    ),
                    &meta.title,
                    font_medium(13.5),
                    t.text,
                    ctx,
                );
                p.text(
                    pos2(rect.right() - 12.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    meta.created_at
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string(),
                    font_regular(11.5),
                    t.text3,
                );
                if resp.clicked() {
                    choose = Some(meta.path.clone());
                }
                ui.add_space(2.0);
            }
            if let Some(path) = choose {
                if let Some(full) = app
                    .runtime
                    .plans
                    .list()
                    .into_iter()
                    .find(|p| p.path == path)
                {
                    app.plan = Some(full);
                }
            }
        }

        if let Some(plan) = &app.plan {
            ui.add_space(14.0);
            egui::Frame::new()
                .fill(t.card)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&plan.title)
                                .font(font_medium(16.0))
                                .color(t.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, t, "Copy", Some(Icon::Copy), false).clicked() {
                                ctx.copy_text(plan.content.clone());
                                app.status = "Copied plan to clipboard".into();
                            }
                            ui.label(
                                RichText::new(&plan.path)
                                    .font(font_mono(11.0))
                                    .color(t.text3),
                            );
                        });
                    });
                    ui.add_space(8.0);
                    hairline(ui, t);
                    ui.add_space(8.0);
                    render_markdown(ui, t, &plan.content, 4242);
                });
        }
    });
    if save_prefs {
        app.save_prefs();
    }
    if refresh_git {
        app.refresh_review_summary();
        app.status = "Refreshed git summary".into();
    }
    if run_review {
        app.start_review(ctx, false);
    }
    if run_security {
        app.start_review(ctx, true);
    }
    if send_agent {
        app.send_review_to_agent(false);
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

fn tool_editor_ui(app: &mut IdeApp, ui: &mut Ui, t: &Theme) {
    let editing = app.tool_form_editing.clone();
    let title = if editing.is_some() {
        "Edit custom tool"
    } else {
        "Add custom tool"
    };
    let mut save = false;
    let mut cancel = false;
    form_card(ui, t, title, |ui| {
        ui.label(
            RichText::new("Runs a shell command with `bash -c`. Arguments are exposed as `HARNESS_ARG_<NAME>` env vars and `HARNESS_TOOL_ARGS` JSON; the workspace is the working directory.")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(6.0);
        let field_w = 560.0;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                if editing.is_some() {
                    ui.label(
                        RichText::new("Name")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.label(
                        RichText::new(&app.tool_form_name)
                            .font(font_mono(12.5))
                            .color(t.text),
                    );
                    ui.add_space(8.0);
                } else {
                    labeled_input(
                        ui,
                        t,
                        "Name",
                        &mut app.tool_form_name,
                        "greet_user",
                        field_w,
                    );
                }
                labeled_input(
                    ui,
                    t,
                    "Description",
                    &mut app.tool_form_description,
                    "What the tool does",
                    field_w,
                );
                labeled_input(
                    ui,
                    t,
                    "Command",
                    &mut app.tool_form_command,
                    "echo hello $HARNESS_ARG_NAME",
                    field_w,
                );
                let mut timeout = app.tool_form_timeout.clone();
                labeled_input(ui, t, "Timeout (seconds)", &mut timeout, "120", 120.0);
                app.tool_form_timeout = timeout;
                labeled_multiline(
                    ui,
                    t,
                    "Input schema (JSON Schema)",
                    &mut app.tool_form_schema,
                    "{\"type\": \"object\", \"properties\": {}}",
                    4,
                    field_w,
                );
                if !app.tool_form_error.is_empty() {
                    ui.label(
                        RichText::new(&app.tool_form_error)
                            .font(font_regular(12.0))
                            .color(t.danger),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    if button(ui, t, "Save tool", Some(Icon::Plus), true).clicked() {
                        save = true;
                    }
                    if button(ui, t, "Cancel", None, false).clicked() {
                        cancel = true;
                    }
                });
            });
        });
    });
    if save {
        app.submit_tool_form();
    }
    if cancel {
        app.tool_form_open = false;
        app.tool_form_editing = None;
        app.tool_form_error.clear();
    }
}

pub fn tools_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let dark = t.dark;
    let run_clicked = false;
    page_scroll(ui, t, "tools", |ui| {
        let enabled_count = app
            .tool_names
            .iter()
            .filter(|n| app.runtime.registry.is_enabled(n))
            .count();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Tools").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} of {} MCP tools enabled — toggle tools, add custom tools and orchestrate agents",
                        enabled_count,
                        app.tool_names.len()
                    ))
                    .font(font_regular(13.0))
                    .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "Add custom tool", Some(Icon::Plus), true).clicked() {
                    app.open_tool_editor(None);
                }
            });
        });

        // ---- Agent orchestration / multi-model strip --------------------------
        ui.add_space(12.0);
        egui::Frame::new()
            .fill(t.card_soft)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    let presets = app.runtime.agent_presets.list();
                    let preset_names: Vec<String> =
                        presets.iter().map(|p| p.name.clone()).collect();
                    let current_preset = presets
                        .iter()
                        .find(|p| p.id == app.agent_preset_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "Full Harness".into());
                    ui.label(
                        RichText::new("Agent preset")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "tools-preset-combo",
                        &current_preset,
                        &preset_names,
                        150.0,
                    ) {
                        if let Some(preset) = presets.iter().find(|p| p.name == sel) {
                            app.agent_preset_id = preset.id.clone();
                            if let Some(model) = preset.model.clone() {
                                if !model.trim().is_empty() {
                                    app.agent_model = model;
                                }
                            }
                            app.status =
                                format!("Selected preset {} for agent orchestration", preset.name);
                        }
                    }
                    let mut model_opts = app.models.clone();
                    if model_opts.is_empty() {
                        model_opts.push(app.chat_model.clone());
                    }
                    if !model_opts.contains(&app.agent_model) {
                        model_opts.insert(0, app.agent_model.clone());
                    }
                    ui.label(
                        RichText::new("Model")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "tools-model-combo",
                        &app.agent_model,
                        &model_opts,
                        150.0,
                    ) {
                        app.agent_model = sel;
                        app.status = format!("Agent fork model: {}", app.agent_model);
                    }
                    if button(ui, t, "Apply preset to chat", None, false).clicked() {
                        let id = app.agent_preset_id.clone();
                        app.apply_agent_preset(&id);
                    }
                    if button(ui, t, "Open Subagents", None, false).clicked() {
                        app.tab = Tab::Agent;
                    }
                    if button(ui, t, "Presets", None, false).clicked() {
                        app.settings_open = true;
                        app.settings_tab = SettingsTab::AgentPresets;
                    }
                    let roster = if app.model_roster.is_empty() {
                        app.models.len().max(1)
                    } else {
                        app.model_roster.len()
                    };
                    chip(ui, t, &format!("multi-model roster: {roster}"));
                });
            });

        if app.tool_form_open {
            ui.add_space(10.0);
            tool_editor_ui(app, ui, t);
        }
        ui.add_space(10.0);

        let split = ui.available_width();
        let list_w = (split * 0.38).clamp(260.0, 380.0);
        let detail_w = split - list_w - 16.0;
        let full_h = (ui.available_height() - 10.0).max(420.0);

        let mut selected_action: Option<String> = None;
        let mut toggled_tool: Option<String> = None;
        let mut edit_tool: Option<String> = None;
        let mut delete_tool: Option<String> = None;
        let mut selected_btn = false;

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(list_w, full_h), Layout::top_down(Align::Min), |ui| {
                let field_w = list_w - 22.0;
                text_field(ui, t, &mut app.tool_search, "Search tools", field_w);
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("harness-tools-list")
                    .max_height(full_h - 50.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let q = app.tool_search.trim().to_lowercase();
                        let names: Vec<String> = app
                            .tool_names
                            .iter()
                            .filter(|n| q.is_empty() || n.to_lowercase().contains(&q))
                            .cloned()
                            .collect();
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for name in &names {
                            let selected = app.selected_tool.as_deref() == Some(name.as_str());
                            let enabled = app.runtime.registry.is_enabled(name);
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            let r = rect.shrink2(vec2(0.0, 1.0));
                            if selected {
                                p.rect_filled(r, CornerRadius::same(8), t.row_selected);
                            } else if resp.hovered() {
                                p.rect_filled(r, CornerRadius::same(8), t.row_hover);
                            }
                            paint_elided(
                                p,
                                Rect::from_min_max(pos2(r.left() + 10.0, r.top()), pos2(r.right() - 48.0, r.bottom())),
                                name,
                                font_mono(12.0),
                                if !enabled {
                                    t.text_disabled
                                } else if selected {
                                    t.text
                                } else {
                                    t.text2
                                },
                                ui.ctx(),
                            );
                            let toggle_rect = Rect::from_center_size(pos2(r.right() - 24.0, r.center().y), vec2(36.0, 20.0));
                            let toggle = switch_at(ui, ui.id().with(("tool-list-toggle", name)), toggle_rect, t, enabled);
                            if toggle.clicked() {
                                toggled_tool = Some(name.clone());
                            } else if resp.clicked() {
                                selected_action = Some(name.clone());
                            }
                        }
                    });
            });
            ui.add_space(16.0);

            ui.allocate_ui_with_layout(vec2(detail_w, full_h), Layout::top_down(Align::Min), |ui| {
                egui::Frame::new()
                    .fill(if dark { t.card_soft } else { t.card_soft })
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let Some(sel) = app.selected_tool.clone() else {
                            ui.add_space(60.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("Select a tool to inspect, toggle and run it")
                                        .font(font_medium(14.0))
                                        .color(t.text2),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Every tool exposed over MCP is available here, including Freefall, plugin, connector and custom tools.")
                                        .font(font_regular(12.0))
                                        .color(t.text3),
                                );
                            });
                            return;
                        };
                        let descriptors = app.runtime.registry.descriptors();
                        let reg_desc = descriptors.iter().find(|d| d.name == sel).cloned();
                        let custom_def = app.runtime.custom_tools.get(&sel);
                        let is_custom = custom_def.is_some();
                        let enabled = app.runtime.registry.is_enabled(&sel);
                        let desc = custom_def
                            .as_ref()
                            .map(|d| d.description.clone())
                            .or_else(|| reg_desc.as_ref().map(|d| d.description.clone()))
                            .unwrap_or_default();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&sel).font(font_mono(14.0)).color(if enabled { t.text } else { t.text_disabled }));
                            chip(ui, t, if enabled { "enabled" } else { "disabled" });
                            chip(ui, t, if is_custom { "custom tool" } else { "registered tool" });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let btn = button_enabled(
                                    ui,
                                    t,
                                    if app.tool_busy { "Running..." } else { "Run tool" },
                                    Some(Icon::Play),
                                    true,
                                    !app.tool_busy && enabled,
                                );
                                if btn.clicked() {
                                    selected_btn = true;
                                }
                                if toggle_switch(ui, t, enabled).on_hover_text("Enable or disable for agents, chat and MCP").clicked() {
                                    toggled_tool = Some(sel.clone());
                                }
                                if is_custom {
                                    if button(ui, t, "Delete", None, false).clicked() {
                                        delete_tool = Some(sel.clone());
                                    }
                                    if button(ui, t, "Edit", None, false).clicked() {
                                        edit_tool = Some(sel.clone());
                                    }
                                }
                            });
                        });
                        if !enabled {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("This tool is disabled: it is hidden from agents, chat and MCP clients until re-enabled.")
                                    .font(font_regular(11.5))
                                    .color(t.warn),
                            );
                        }
                        if !desc.is_empty() {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(RichText::new(desc).font(font_regular(12.5)).color(t.text2)).wrap(),
                            );
                        }
                        if let Some(def) = &custom_def {
                            ui.add_space(6.0);
                            ui.label(RichText::new("Command").font(font_medium(12.0)).color(t.text2));
                            ui.label(
                                RichText::new(format!("bash -c '{}'", truncate(&def.command, 260)))
                                    .font(font_mono(11.5))
                                    .color(t.text3),
                            );
                        }
                        ui.add_space(10.0);
                        hairline(ui, t);
                        ui.add_space(10.0);
                        ui.label(RichText::new("Arguments (JSON)").font(font_medium(12.0)).color(t.text2));
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(t.input_bg)
                            .stroke(Stroke::new(1.0, t.border_strong))
                            .corner_radius(10)
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    TextEdit::multiline(&mut app.tool_args)
                                        .frame(false)
                                        .font(font_mono(12.5))
                                        .text_color(t.text)
                                        .desired_width(ui.available_width())
                                        .desired_rows(7)
                                        .margin(Margin::ZERO),
                                );
                            });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Result").font(font_medium(12.0)).color(t.text2));
                            if app.tool_busy {
                                ui.add(egui::Spinner::new().size(12.0).color(t.text3));
                            } else if !app.tool_result.is_empty() {
                                chip(ui, t, if app.tool_result_error { "error" } else { "ok" });
                            }
                        });
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(t.code_bg)
                            .stroke(Stroke::new(1.0, t.border))
                            .corner_radius(10)
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ScrollArea::vertical()
                                    .id_salt("harness-tool-result")
                                    .max_height(240.0)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let text = if app.tool_result.is_empty() {
                                            "Run the tool to see its output here.".to_string()
                                        } else {
                                            app.tool_result.clone()
                                        };
                                        let job = LayoutJob::single_section(
                                            text,
                                            fmt(
                                                font_mono(12.0),
                                                if app.tool_result_error { t.danger } else { t.text2 },
                                            ),
                                        );
                                        ui.add(egui::Label::new(job).selectable(true));
                                    });
                            });
                    });
            });
        });
        if let Some(name) = selected_action {
            app.selected_tool = Some(name.clone());
            if let Some(d) = app
                .runtime
                .registry
                .descriptors()
                .into_iter()
                .find(|d| d.name == name)
            {
                app.tool_args = example_from_schema(&d.input_schema.to_string());
            }
            app.tool_result.clear();
            app.tool_result_error = false;
        }
        if let Some(name) = toggled_tool {
            app.toggle_tool(&name);
        }
        if let Some(name) = edit_tool {
            app.open_tool_editor(Some(&name));
        }
        if let Some(name) = delete_tool {
            app.delete_custom_tool(&name);
        }
        if run_clicked || selected_btn {
            app.run_selected_tool(ctx);
        }
    });
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

fn skill_editor_ui(app: &mut IdeApp, ui: &mut Ui, t: &Theme) {
    let editing = app.skill_form_editing.clone();
    let title = if editing.is_some() {
        "Edit skill"
    } else {
        "Add skill"
    };
    let mut save = false;
    let mut cancel = false;
    form_card(ui, t, title, |ui| {
        ui.label(
            RichText::new("Saved to <project>/.harness/skills/<name>/SKILL.md. Type /name in the composer to invoke it; enabled skills are also advertised to the model.")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(6.0);
        let field_w = 560.0;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                if editing.is_some() {
                    ui.label(
                        RichText::new("Name")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.label(
                        RichText::new(&app.skill_form_name)
                            .font(font_mono(12.5))
                            .color(t.text),
                    );
                    ui.add_space(8.0);
                } else {
                    labeled_input(
                        ui,
                        t,
                        "Name",
                        &mut app.skill_form_name,
                        "release-checklist (lowercase, hyphens)",
                        field_w,
                    );
                }
                labeled_input(
                    ui,
                    t,
                    "Description",
                    &mut app.skill_form_description,
                    "When to use this skill",
                    field_w,
                );
                labeled_input(
                    ui,
                    t,
                    "When to use (optional)",
                    &mut app.skill_form_when,
                    "Use when preparing a release",
                    field_w,
                );
                labeled_multiline(
                    ui,
                    t,
                    "Instructions",
                    &mut app.skill_form_body,
                    "Step-by-step instructions the agent should follow...",
                    6,
                    field_w,
                );
                if !app.skill_form_error.is_empty() {
                    ui.label(
                        RichText::new(&app.skill_form_error)
                            .font(font_regular(12.0))
                            .color(t.danger),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    if button(ui, t, "Save skill", Some(Icon::Plus), true).clicked() {
                        save = true;
                    }
                    if button(ui, t, "Cancel", None, false).clicked() {
                        cancel = true;
                    }
                });
            });
        });
    });
    if save {
        app.submit_skill_form();
    }
    if cancel {
        app.skill_form_open = false;
        app.skill_form_editing = None;
        app.skill_form_error.clear();
    }
}

pub fn skills_page(app: &mut IdeApp, ui: &mut Ui, _ctx: &egui::Context, t: &Theme) {
    page_scroll(ui, t, "skills", |ui| {
        let all_skills = app.runtime.skills.all_summaries();
        let enabled_count = all_skills
            .iter()
            .filter(|s| app.runtime.skills.is_enabled(&s.name))
            .count();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Skills")
                        .font(font_medium(22.0))
                        .color(t.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} of {} skills enabled from workspace, user and plugin roots",
                        enabled_count,
                        all_skills.len()
                    ))
                    .font(font_regular(13.0))
                    .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "Add skill", Some(Icon::Plus), true).clicked() {
                    app.open_skill_editor(None);
                }
            });
        });
        if app.skill_form_open {
            ui.add_space(12.0);
            skill_editor_ui(app, ui, t);
        }

        section_caption(ui, t, "Available skills");
        if all_skills.is_empty() {
            ui.label(
                RichText::new("No skills discovered.")
                    .font(font_regular(12.5))
                    .color(t.text2),
            );
        }
        let mut toggle_skill: Option<(String, bool)> = None;
        let mut edit_skill: Option<String> = None;
        let mut delete_skill: Option<String> = None;
        let mut use_skill: Option<String> = None;
        let workspace_root = std::fs::canonicalize(&app.runtime.workspace_root)
            .unwrap_or_else(|_| app.runtime.workspace_root.clone());
        for s in &all_skills {
            let enabled = app.runtime.skills.is_enabled(&s.name);
            let writable = s.provider != "plugin"
                && std::fs::canonicalize(&s.path)
                    .map(|p| p.starts_with(&workspace_root))
                    .unwrap_or(false);
            egui::Frame::new()
                .fill(t.card)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (tile, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                        ui.painter().rect_filled(
                            tile,
                            CornerRadius::same(9),
                            if enabled { t.accent_soft } else { t.card_soft },
                        );
                        paint_icon(
                            ui.painter(),
                            tile.shrink(9.0),
                            Icon::Book,
                            if enabled { t.accent_text } else { t.text3 },
                            1.5,
                        );
                        ui.add_space(4.0);
                        let text_w = (ui.available_width() - 300.0).max(140.0);
                        ui.allocate_ui_with_layout(
                            vec2(text_w, 10.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_max_width(text_w);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("/{}", s.name))
                                            .font(font_mono(13.0))
                                            .color(if enabled { t.text } else { t.text_disabled }),
                                    );
                                    chip(ui, t, &s.provider);
                                    chip(ui, t, &s.source);
                                    if !enabled {
                                        chip(ui, t, "disabled");
                                    }
                                    if !s.invocation.model_invocable {
                                        chip(ui, t, "manual only");
                                    }
                                });
                                if !s.description.trim().is_empty() {
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&s.description)
                                                .font(font_regular(12.5))
                                                .color(if enabled { t.text2 } else { t.text3 }),
                                        )
                                        .wrap(),
                                    );
                                }
                                if let Some(w) =
                                    s.when_to_use.as_ref().filter(|w| !w.trim().is_empty())
                                {
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(format!("When to use: {w}"))
                                            .font(font_regular(11.5))
                                            .color(t.text3),
                                    );
                                }
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button_enabled(ui, t, "Use", None, false, enabled).clicked() {
                                use_skill = Some(s.name.clone());
                            }
                            if writable {
                                if button(ui, t, "Delete", None, false).clicked() {
                                    delete_skill = Some(s.name.clone());
                                }
                                if button(ui, t, "Edit", None, false).clicked() {
                                    edit_skill = Some(s.name.clone());
                                }
                            }
                            if toggle_switch(ui, t, enabled)
                                .on_hover_text("Enable or disable skill")
                                .clicked()
                            {
                                toggle_skill = Some((s.name.clone(), !enabled));
                            }
                        });
                    });
                });
            ui.add_space(8.0);
        }
        if let Some((name, enabled)) = toggle_skill {
            match app.runtime.skills.set_enabled(&name, enabled) {
                Ok(()) => {
                    app.status = format!(
                        "Skill {} {}",
                        name,
                        if enabled { "enabled" } else { "disabled" }
                    )
                }
                Err(e) => app.status = format!("Could not update skill: {e:#}"),
            }
        }
        if let Some(name) = edit_skill {
            app.open_skill_editor(Some(&name));
        }
        if let Some(name) = delete_skill {
            app.delete_skill(&name);
        }
        if let Some(name) = use_skill {
            if app.new_session() {
                app.chat_input = format!("/{name} ");
            }
            app.popover = Popover::None;
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new("Tip: type /skill-name in the composer to expand a skill's instructions, or let the agent load skills on demand with load_skill. Disabled skills are hidden from the catalog and /invocations.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
    });
}

// ---------------------------------------------------------------------------
// Subagents
// ---------------------------------------------------------------------------

pub fn agent_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let runs = app.runtime.agents.list();
    let presets = app.runtime.agent_presets.list();
    let mut fork = false;
    let mut apply_to_chat: Option<String> = None;
    let mut open_presets = false;
    let mut chosen_preset: Option<String> = None;
    let mut chosen_model: Option<String> = None;
    page_scroll(ui, t, "agent", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Subagents")
                        .font(font_medium(22.0))
                        .color(t.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Orchestrate forked agents with named presets and per-fork models",
                    )
                    .font(font_regular(13.0))
                    .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "Manage presets", Some(Icon::Sliders), false).clicked() {
                    open_presets = true;
                }
                if button(ui, t, "Open Settings", None, false).clicked() {
                    app.settings_open = true;
                    app.settings_tab = SettingsTab::AgentPresets;
                }
            });
        });
        ui.add_space(16.0);

        egui::Frame::new()
            .fill(t.card_soft)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    ui.label(
                        RichText::new("Agent preset")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    let preset_names: Vec<String> =
                        presets.iter().map(|p| p.name.clone()).collect();
                    let current_preset = presets
                        .iter()
                        .find(|p| p.id == app.agent_preset_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "Full Harness".into());
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "agent-preset-combo",
                        &current_preset,
                        &preset_names,
                        170.0,
                    ) {
                        if let Some(preset) = presets.iter().find(|p| p.name == sel) {
                            chosen_preset = Some(preset.id.clone());
                        }
                    }
                    ui.label(
                        RichText::new("Model")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    let mut model_opts = app.models.clone();
                    if model_opts.is_empty() {
                        model_opts.push(app.chat_model.clone());
                    }
                    let preset_default = presets
                        .iter()
                        .find(|p| p.id == app.agent_preset_id)
                        .and_then(|p| p.model.clone())
                        .filter(|m| !m.trim().is_empty())
                        .unwrap_or_else(|| app.chat_model.clone());
                    let current_model = if app.agent_model.trim().is_empty() {
                        preset_default.clone()
                    } else {
                        app.agent_model.clone()
                    };
                    if !model_opts.contains(&current_model) {
                        model_opts.insert(0, current_model.clone());
                    }
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "agent-model-combo",
                        &current_model,
                        &model_opts,
                        170.0,
                    ) {
                        chosen_model = Some(sel);
                    }
                    if button(ui, t, "Use for chat", None, false).clicked() {
                        apply_to_chat = Some(app.agent_preset_id.clone());
                    }
                    let roster = app.model_roster.len().max(app.models.len());
                    chip(ui, t, &format!("multi-model roster: {roster}"));
                });
                if let Some(preset) = presets.iter().find(|p| p.id == app.agent_preset_id) {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "{} · permission {} · agent {}{}",
                            preset.description,
                            preset.permission,
                            preset.agent.clone().unwrap_or_else(|| "default".into()),
                            preset
                                .model
                                .as_ref()
                                .map(|m| format!(" · model {m}"))
                                .unwrap_or_default()
                        ))
                        .font(font_regular(11.5))
                        .color(t.text3),
                    );
                    if !preset.system_prompt.trim().is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(truncate(preset.system_prompt.trim(), 220))
                                .font(font_mono(11.0))
                                .color(t.text3),
                        );
                    }
                }
            });

        ui.add_space(12.0);
        egui::Frame::new()
            .fill(t.card)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Prompt")
                        .font(font_medium(12.5))
                        .color(t.text2),
                );
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(t.input_bg)
                    .stroke(Stroke::new(1.0, t.border_strong))
                    .corner_radius(10)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            TextEdit::multiline(&mut app.agent_prompt)
                                .frame(false)
                                .font(font_regular(14.0))
                                .text_color(t.text)
                                .hint_text(
                                    RichText::new("Describe the task for the forked agent...")
                                        .font(font_regular(14.0))
                                        .color(t.text3),
                                )
                                .desired_width(ui.available_width())
                                .desired_rows(3)
                                .margin(Margin::ZERO),
                        );
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if button_enabled(
                        ui,
                        t,
                        if app.agent_busy {
                            "Agent running..."
                        } else {
                            "Fork agent"
                        },
                        Some(Icon::Branch),
                        true,
                        !app.agent_busy && !app.agent_prompt.trim().is_empty(),
                    )
                    .clicked()
                    {
                        fork = true;
                    }
                    ui.add_space(4.0);
                    if toggle_switch(ui, t, app.agent_wait).clicked() {
                        app.agent_wait = !app.agent_wait;
                    }
                    ui.label(
                        RichText::new("Wait for completion")
                            .font(font_regular(12.5))
                            .color(t.text2),
                    );
                });
            });

        section_caption(ui, t, &format!("Agent runs ({})", runs.len()));
        if runs.is_empty() {
            ui.label(
                RichText::new("No subagent runs yet.")
                    .font(font_regular(12.5))
                    .color(t.text2),
            );
        }
        let mut cancel: Option<String> = None;
        for run in runs.iter().rev() {
            egui::Frame::new()
                .fill(t.card)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let state_txt = format!("{:?}", run.state);
                        let (dot_col, _) = match state_txt.as_str() {
                            "Completed" => (t.ok, ()),
                            "Failed" | "Cancelled" | "TimedOut" => (t.danger, ()),
                            "Running" | "Queued" => (t.accent, ()),
                            _ => (t.text3, ()),
                        };
                        let (drect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().circle_filled(drect.center(), 4.0, dot_col);
                        ui.label(
                            RichText::new(truncate(&run.id, 10))
                                .font(font_mono(12.0))
                                .color(t.text),
                        );
                        chip(ui, t, &state_txt);
                        if let Some(name) = &run.name {
                            chip(ui, t, name);
                        }
                        if let Some(model) = &run.model {
                            chip(ui, t, model);
                        }
                        ui.label(
                            RichText::new(truncate(&run.prompt.replace('\n', " "), 90))
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if matches!(state_txt.as_str(), "Running" | "Queued") {
                                if button(ui, t, "Cancel", Some(Icon::X), false).clicked() {
                                    cancel = Some(run.id.clone());
                                }
                            }
                            ui.label(
                                RichText::new(
                                    run.started_at
                                        .with_timezone(&chrono::Local)
                                        .format("%H:%M:%S")
                                        .to_string(),
                                )
                                .font(font_regular(11.0))
                                .color(t.text3),
                            );
                        });
                    });
                    let tail = if !run.output_tail.trim().is_empty() {
                        run.output_tail.clone()
                    } else if let Some(err) = &run.error {
                        err.clone()
                    } else {
                        String::new()
                    };
                    if !tail.trim().is_empty() {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(truncate(&tail, 500))
                                    .font(font_mono(11.5))
                                    .color(t.text2),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                });
            ui.add_space(6.0);
        }
        if let Some(id) = cancel {
            let _ = app.runtime.agents.cancel(&id);
            app.status = format!("Cancelled agent {}", truncate(&id, 8));
        }

        if !app.agent_log.is_empty() {
            section_caption(ui, t, "Activity log");
            egui::Frame::new()
                .fill(t.code_bg)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(10)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for line in app.agent_log.iter().rev().take(12) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(line).font(font_mono(11.5)).color(t.text2),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                });
        }
        if !app.agent_output.trim().is_empty() {
            section_caption(ui, t, "Latest output");
            egui::Frame::new()
                .fill(t.code_bg)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(10)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate(&app.agent_output, 8000))
                                .font(font_mono(11.5))
                                .color(t.text2),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
        }
    });
    if let Some(id) = chosen_preset {
        app.agent_preset_id = id.clone();
        if let Some(preset) = app.runtime.agent_presets.get(&id) {
            app.agent_model = preset
                .model
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| preset_default_model(app));
            app.status = format!("Subagent preset: {}", preset.name);
        }
    }
    if let Some(model) = chosen_model {
        app.agent_model = model;
        app.status = format!("Subagent model: {}", app.agent_model);
    }
    if let Some(id) = apply_to_chat {
        app.apply_agent_preset(&id);
    }
    if open_presets {
        app.settings_open = true;
        app.settings_tab = SettingsTab::AgentPresets;
    }
    if fork {
        app.agent_busy = true;
        app.fork_agent(ctx);
    }
}

fn preset_default_model(app: &IdeApp) -> String {
    app.runtime
        .agent_presets
        .active()
        .and_then(|p| p.model)
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| app.runtime.harness.config().model)
}
