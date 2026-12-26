//! Workspace surfaces added alongside the original pages: Co-work (autonomous
//! agents across every app), Projects (OpenAI/Claude-style projects), Work
//! (Codex/OpenAI-style kanban work items) and Design Studio (a specialized
//! Claude-Design-style workspace with generated HTML previews).

use std::sync::atomic::Ordering;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};

use super::pages::{
    chip, combo_string, form_card, labeled_input, labeled_multiline, page_scroll, section_caption,
    selectable_pill,
};
use super::theme::*;
use super::widgets::*;
use super::*;

// ---------------------------------------------------------------------------
// Co-work
// ---------------------------------------------------------------------------

pub fn cowork_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let catalog = crate::cowork::app_catalog();
    let runs = app.runtime.cowork.list();
    let presets = app.runtime.agent_presets.list();
    let projects = app.runtime.projects.list();
    let work_items = app.runtime.work_items.list();
    let mut start_run = false;
    let mut cancel_run: Option<String> = None;
    let mut delete_run: Option<String> = None;
    let mut open_session: Option<String> = None;

    page_scroll(ui, t, "cowork", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Co-work").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Autonomous agents that work alongside you across every app — Chat, Code, Projects, Work, Design, Automation, Research and Connectors")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let running = runs.iter().filter(|r| r.status == "running").count();
                chip(ui, t, &format!("{} running · {} total", running, runs.len()));
            });
        });

        // ---- App blueprints ------------------------------------------------
        section_caption(ui, t, "Choose an app to co-work in");
        let selected_app = app.cowork_app.clone();
        let cols = if ui.available_width() >= 900.0 { 4 } else { 3 };
        for row in catalog.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let card_w =
                    (ui.available_width() - 10.0 * (cols as f32 - 1.0)) / cols as f32 - 2.0;
                for entry in row {
                    let id = entry["id"].as_str().unwrap_or("chat").to_string();
                    let title = entry["title"].as_str().unwrap_or("Chat").to_string();
                    let desc = entry["description"].as_str().unwrap_or("").to_string();
                    let starter = entry["starter"].as_str().unwrap_or("").to_string();
                    let selected = selected_app == id;
                    ui.allocate_ui_with_layout(
                        vec2(card_w, 124.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            egui::Frame::new()
                                .fill(if selected { t.accent_soft } else { t.card })
                                .stroke(Stroke::new(
                                    1.0,
                                    if selected { t.accent } else { t.border },
                                ))
                                .corner_radius(12)
                                .inner_margin(Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(card_w - 24.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&title).font(font_medium(13.5)).color(
                                                if selected { t.accent_text } else { t.text },
                                            ),
                                        );
                                        if selected {
                                            let _ = chip(ui, t, "selected");
                                        }
                                    });
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&desc)
                                                .font(font_regular(11.0))
                                                .color(t.text2),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(6.0);
                                    if button(
                                        ui,
                                        t,
                                        if selected { "Selected" } else { "Co-work here" },
                                        None,
                                        false,
                                    )
                                    .clicked()
                                        && !selected
                                    {
                                        app.cowork_app = id.clone();
                                        if app.cowork_goal.trim().is_empty() {
                                            app.cowork_goal = starter.clone();
                                            if app.cowork_title.trim().is_empty() {
                                                app.cowork_title = format!("{title} co-work");
                                            }
                                        }
                                    }
                                });
                        },
                    );
                }
            });
            ui.add_space(8.0);
        }

        // ---- New run form ---------------------------------------------------
        ui.add_space(4.0);
        form_card(ui, t, "Start a co-work run", |ui| {
            ui.label(
                RichText::new("The autonomous agent plans, uses tools, creates real artifacts in the workspace and verifies results. Runs persist in cowork.json and appear below with a live step timeline.")
                    .font(font_regular(11.5))
                    .color(t.text3),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let field_w = ((ui.available_width() - 280.0) / 2.0).max(170.0);
                ui.vertical(|ui| {
                    labeled_input(
                        ui,
                        t,
                        "Run title (optional)",
                        &mut app.cowork_title,
                        "Launch page redesign",
                        field_w,
                    );
                });
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Agent preset")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let mut opts = vec!["(active preset)".to_string()];
                    opts.extend(presets.iter().map(|p| p.name.clone()));
                    let current = presets
                        .iter()
                        .find(|p| p.id == app.cowork_preset_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "(active preset)".into());
                    if let Some(sel) =
                        combo_string(ui, t, "cowork-preset-combo", &current, &opts, field_w)
                    {
                        if sel == "(active preset)" {
                            app.cowork_preset_id.clear();
                        } else if let Some(p) = presets.iter().find(|p| p.name == sel) {
                            app.cowork_preset_id = p.id.clone();
                        }
                    }
                    ui.add_space(6.0);
                });
            });
            ui.horizontal(|ui| {
                let field_w = ((ui.available_width() - 280.0) / 2.0).max(170.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Model override")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let mut opts = vec!["(preset / default model)".to_string()];
                    opts.extend(app.models.clone());
                    if !app.cowork_model.trim().is_empty() && !opts.contains(&app.cowork_model) {
                        opts.push(app.cowork_model.clone());
                    }
                    let current = if app.cowork_model.trim().is_empty() {
                        "(preset / default model)".to_string()
                    } else {
                        app.cowork_model.clone()
                    };
                    if let Some(sel) =
                        combo_string(ui, t, "cowork-model-combo", &current, &opts, field_w)
                    {
                        app.cowork_model = if sel.starts_with('(') {
                            String::new()
                        } else {
                            sel
                        };
                    }
                    ui.add_space(6.0);
                });
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Project context")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let mut opts = vec!["(no project)".to_string()];
                    opts.extend(projects.iter().map(|p| p.name.clone()));
                    let current = projects
                        .iter()
                        .find(|p| p.id == app.cowork_project_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| "(no project)".into());
                    if let Some(sel) =
                        combo_string(ui, t, "cowork-project-combo", &current, &opts, field_w)
                    {
                        app.cowork_project_id = if sel == "(no project)" {
                            String::new()
                        } else {
                            projects
                                .iter()
                                .find(|p| p.name == sel)
                                .map(|p| p.id.clone())
                                .unwrap_or_default()
                        };
                    }
                    ui.add_space(6.0);
                });
            });
            ui.horizontal(|ui| {
                let field_w = ((ui.available_width() - 280.0) / 2.0).max(170.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Work item")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let mut opts = vec!["(no work item)".to_string()];
                    opts.extend(work_items.iter().map(|w| w.title.clone()));
                    let current = work_items
                        .iter()
                        .find(|w| w.id == app.cowork_work_item_id)
                        .map(|w| w.title.clone())
                        .unwrap_or_else(|| "(no work item)".into());
                    if let Some(sel) =
                        combo_string(ui, t, "cowork-work-combo", &current, &opts, field_w)
                    {
                        app.cowork_work_item_id = if sel == "(no work item)" {
                            String::new()
                        } else {
                            work_items
                                .iter()
                                .find(|w| w.title == sel)
                                .map(|w| w.id.clone())
                                .unwrap_or_default()
                        };
                    }
                    ui.add_space(6.0);
                });
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    let app_title = crate::cowork::app_title(&app.cowork_app);
                    ui.label(
                        RichText::new("Co-work app")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            app_title,
                            crate::cowork::app_instructions(&app.cowork_app)
                        ))
                        .font(font_regular(11.0))
                        .color(t.text3),
                    );
                });
            });
            ui.add_space(6.0);
            let goal_w = (ui.available_width() - 20.0).min(760.0);
            labeled_multiline(
                ui,
                t,
                "Goal",
                &mut app.cowork_goal,
                "Describe what the autonomous co-work agent should accomplish, including constraints and expected deliverables...",
                4,
                goal_w,
            );
            ui.horizontal(|ui| {
                if button(ui, t, "Start co-work run", Some(Icon::Play), true).clicked() {
                    start_run = true;
                }
                let app_id = app.cowork_app.clone();
                if button(ui, t, "Insert starter goal", Some(Icon::Sparkle), false).clicked() {
                    if let Some(entry) = catalog
                        .iter()
                        .find(|e| e["id"].as_str() == Some(app_id.as_str()))
                    {
                        app.cowork_goal = entry["starter"].as_str().unwrap_or("").to_string();
                        if app.cowork_title.trim().is_empty() {
                            app.cowork_title =
                                format!("{} co-work", entry["title"].as_str().unwrap_or("Chat"));
                        }
                    }
                }
                ui.label(
                    RichText::new(
                        "Runs in the background; watch steps live below or cancel between steps.",
                    )
                    .font(font_regular(11.0))
                    .color(t.text3),
                );
            });
        });

        // ---- Runs master/detail ---------------------------------------------
        section_caption(ui, t, &format!("Co-work runs ({})", runs.len()));
        if runs.is_empty() {
            egui::Frame::new()
                .fill(t.card_soft)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No co-work runs yet").font(font_medium(14.0)).color(t.text));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Pick an app above, describe a goal and start an autonomous agent. Each run gets its own chat session, tool timeline and deliverable summary.")
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                    });
                });
        } else {
            let split = ui.available_width();
            let list_w = (split * 0.30).clamp(230.0, 310.0);
            let detail_w = split - list_w - 14.0;
            let full_h = 560.0;
            if app.cowork_selected.is_none()
                || !runs
                    .iter()
                    .any(|r| Some(&r.id) == app.cowork_selected.as_ref())
            {
                app.cowork_selected = runs.first().map(|r| r.id.clone());
            }
            let selected_id = app.cowork_selected.clone();
            ui.horizontal_top(|ui| {
                // Run list
                ui.allocate_ui_with_layout(vec2(list_w, full_h), Layout::top_down(Align::Min), |ui| {
                    ScrollArea::vertical()
                        .id_salt("ann-cowork-runs")
                        .max_height(full_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for run in &runs {
                                let selected = selected_id.as_deref() == Some(run.id.as_str());
                                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                let p = ui.painter();
                                if selected {
                                    p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                                } else if resp.hovered() {
                                    p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                                }
                                let status_col = match run.status.as_str() {
                                    "completed" => t.ok,
                                    "failed" => t.danger,
                                    "cancelled" => t.warn,
                                    _ => t.accent,
                                };
                                p.circle_filled(pos2(rect.left() + 14.0, rect.top() + 17.0), 3.5, status_col);
                                paint_elided(
                                    p,
                                    Rect::from_min_max(pos2(rect.left() + 26.0, rect.top() + 5.0), pos2(rect.right() - 8.0, rect.top() + 23.0)),
                                    &run.title,
                                    font_medium(12.5),
                                    t.text,
                                    ui.ctx(),
                                );
                                p.text(
                                    pos2(rect.left() + 12.0, rect.top() + 38.0),
                                    Align2::LEFT_CENTER,
                                    format!("{} · {}", crate::cowork::app_title(&run.app), run.status),
                                    font_regular(10.5),
                                    t.text3,
                                );
                                if resp.clicked() {
                                    app.cowork_selected = Some(run.id.clone());
                                }
                                ui.add_space(3.0);
                            }
                        });
                });
                ui.add_space(14.0);
                // Run detail
                ui.allocate_ui_with_layout(vec2(detail_w, full_h), Layout::top_down(Align::Min), |ui| {
                    let selected = selected_id.as_ref().and_then(|id| runs.iter().find(|r| &r.id == id)).cloned();
                    egui::Frame::new()
                        .fill(t.card)
                        .stroke(Stroke::new(1.0, t.border))
                        .corner_radius(12)
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let Some(run) = selected else {
                                ui.label(RichText::new("Select a run to inspect its steps.").font(font_regular(12.5)).color(t.text2));
                                return;
                            };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&run.title).font(font_medium(15.0)).color(t.text));
                                chip(ui, t, &crate::cowork::app_title(&run.app));
                                chip(ui, t, &run.status);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if button(ui, t, "Delete", None, false).clicked() {
                                        delete_run = Some(run.id.clone());
                                    }
                                    if !run.session_id.is_empty() && button(ui, t, "Open chat", Some(Icon::Message), false).clicked() {
                                        open_session = Some(run.session_id.clone());
                                    }
                                    if run.status == "running" && button(ui, t, "Cancel", Some(Icon::X), false).clicked() {
                                        cancel_run = Some(run.id.clone());
                                    }
                                });
                            });
                            ui.add_space(3.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                                if let Some(m) = &run.model {
                                    chip(ui, t, m);
                                }
                                if let Some(p) = &run.preset_id {
                                    if let Some(preset) = presets.iter().find(|x| &x.id == p) {
                                        chip(ui, t, &format!("preset: {}", preset.name));
                                    }
                                }
                                if let Some(pid) = &run.project_id {
                                    if let Some(project) = projects.iter().find(|x| &x.id == pid) {
                                        chip(ui, t, &format!("project: {}", project.name));
                                    }
                                }
                                if let Some(wid) = &run.work_item_id {
                                    if let Some(item) = work_items.iter().find(|x| &x.id == wid) {
                                        chip(ui, t, &format!("work: {}", item.title));
                                    }
                                }
                                chip(ui, t, &run.id);
                            });
                            ui.add_space(6.0);
                            ui.label(RichText::new("Goal").font(font_medium(12.0)).color(t.text2));
                            ui.add(
                                egui::Label::new(RichText::new(truncate(&run.goal, 1200)).font(font_regular(12.5)).color(t.text))
                                    .wrap()
                                    .selectable(true),
                            );
                            if let Some(err) = &run.error {
                                ui.add_space(4.0);
                                ui.label(RichText::new(truncate(err, 600)).font(font_regular(12.0)).color(t.danger));
                            }
                            ui.add_space(8.0);
                            hairline(ui, t);
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("Steps ({})", run.steps.len())).font(font_medium(12.0)).color(t.text2));
                                if run.status == "running" {
                                    ui.add(egui::Spinner::new().size(11.0).color(t.text3));
                                }
                            });
                            ScrollArea::vertical()
                                .id_salt(("ann-cowork-steps", &run.id))
                                .max_height(210.0)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    if run.steps.is_empty() {
                                        ui.label(RichText::new("Waiting for the agent to take its first step...").font(font_regular(11.5)).color(t.text3));
                                    }
                                    for step in &run.steps {
                                        let time = step
                                            .at
                                            .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
                                            .unwrap_or_default();
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = vec2(5.0, 2.0);
                                            ui.label(RichText::new(time).font(font_mono(10.0)).color(t.text3));
                                            if let Some(tool) = &step.tool {
                                                chip(ui, t, tool);
                                            }
                                            ui.label(RichText::new(&step.summary).font(font_regular(11.5)).color(t.text2));
                                        });
                                        if !step.detail.trim().is_empty() {
                                            ui.label(
                                                RichText::new(truncate(step.detail.trim(), 260).replace('\n', " "))
                                                    .font(font_mono(10.5))
                                                    .color(t.text3),
                                            );
                                        }
                                        ui.add_space(3.0);
                                    }
                                });
                            ui.add_space(6.0);
                            hairline(ui, t);
                            ui.add_space(6.0);
                            ui.label(RichText::new("Deliverable").font(font_medium(12.0)).color(t.text2));
                            egui::Frame::new()
                                .fill(t.code_bg)
                                .stroke(Stroke::new(1.0, t.border))
                                .corner_radius(10)
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let text = if !run.result.trim().is_empty() {
                                        truncate(run.result.trim(), 5000)
                                    } else if run.status == "running" {
                                        "The agent is working... the deliverable summary will appear here when it finishes.".to_string()
                                    } else if let Some(err) = &run.error {
                                        format!("Run ended with an error: {}", truncate(err, 800))
                                    } else {
                                        "No deliverable summary was recorded.".to_string()
                                    };
                                    ui.add(
                                        egui::Label::new(RichText::new(text).font(font_mono(11.5)).color(t.text2))
                                            .wrap()
                                            .selectable(true),
                                    );
                                });
                        });
                });
            });
        }
    });

    if start_run {
        app.start_cowork(ctx);
    }
    if let Some(id) = cancel_run {
        if let Some(flag) = app.cowork_cancel_flags.get(&id) {
            flag.store(true, Ordering::SeqCst);
            app.status = format!("Stopping co-work run {} after the current step...", id);
        } else {
            app.status = format!("Co-work run {} is not cancellable in this process", id);
        }
    }
    if let Some(id) = delete_run {
        match app.runtime.cowork.delete(&id) {
            Ok(removed) => {
                app.status = format!("Deleted co-work run {}", removed.title);
                if app.cowork_selected.as_deref() == Some(id.as_str()) {
                    app.cowork_selected = None;
                }
            }
            Err(e) => app.status = format!("Could not delete co-work run: {e:#}"),
        }
    }
    if let Some(sid) = open_session {
        app.open_session(&sid);
    }
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

pub fn projects_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let projects = app.runtime.projects.list();
    let mut new_project = false;
    let mut save_project = false;
    let mut cancel_project = false;
    let mut delete_project: Option<String> = None;
    let mut open_project_chat: Option<String> = None;
    let mut add_file = false;
    let mut remove_file: Option<(String, String)> = None;
    let mut detach_session: Option<(String, String)> = None;
    let mut open_session_link: Option<String> = None;
    let mut toggle_pin: Option<String> = None;
    let mut edit_project: Option<String> = None;

    page_scroll(ui, t, "projects", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Projects").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Group chats, custom instructions and knowledge files like OpenAI / Claude Projects")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "New project", Some(Icon::Plus), true).clicked() {
                    new_project = true;
                }
            });
        });

        if app.project_form_open {
            ui.add_space(12.0);
            let title = if app.project_form_editing.is_some() {
                "Edit project"
            } else {
                "New project"
            };
            let mut field_w = (ui.available_width() - 20.0).min(620.0);
            if field_w < 300.0 {
                field_w = 300.0;
            }
            form_card(ui, t, title, |ui| {
                labeled_input(
                    ui,
                    t,
                    "Name",
                    &mut app.project_form_name,
                    "Product launch",
                    field_w,
                );
                labeled_input(
                    ui,
                    t,
                    "Description",
                    &mut app.project_form_description,
                    "What this project is about",
                    field_w,
                );
                labeled_multiline(
                    ui,
                    t,
                    "Custom instructions",
                    &mut app.project_form_instructions,
                    "Always answer in a concise, practical tone. Prefer TypeScript examples...",
                    4,
                    field_w,
                );
                if !app.project_form_error.is_empty() {
                    ui.label(
                        RichText::new(&app.project_form_error)
                            .font(font_regular(12.0))
                            .color(t.danger),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    if button(
                        ui,
                        t,
                        if app.project_form_editing.is_some() {
                            "Save project"
                        } else {
                            "Create project"
                        },
                        Some(Icon::Check),
                        true,
                    )
                    .clicked()
                    {
                        save_project = true;
                    }
                    if button(ui, t, "Cancel", Some(Icon::X), false).clicked() {
                        cancel_project = true;
                    }
                });
            });
        }

        if projects.is_empty() {
            ui.add_space(14.0);
            egui::Frame::new()
                .fill(t.card_soft)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(26))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No projects yet").font(font_medium(14.0)).color(t.text));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Create a project to keep custom instructions, knowledge files and related chats together. Co-work agents can read and update projects through project_manager.")
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                    });
                });
            return;
        }

        if app.projects_selected.is_none()
            || !projects
                .iter()
                .any(|p| Some(&p.id) == app.projects_selected.as_ref())
        {
            app.projects_selected = projects.first().map(|p| p.id.clone());
        }
        let selected_id = app.projects_selected.clone();
        let selected = selected_id
            .as_ref()
            .and_then(|id| projects.iter().find(|p| &p.id == id))
            .cloned();

        ui.add_space(14.0);
        let split = ui.available_width();
        let list_w = (split * 0.30).clamp(220.0, 300.0);
        let detail_w = split - list_w - 14.0;
        let full_h = 580.0;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(list_w, full_h), Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical()
                    .id_salt("ann-projects-list")
                    .max_height(full_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for project in &projects {
                            let selected = selected_id.as_deref() == Some(project.id.as_str());
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            if selected {
                                p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                            } else if resp.hovered() {
                                p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                            }
                            paint_icon(
                                p,
                                Rect::from_center_size(pos2(rect.left() + 18.0, rect.top() + 20.0), vec2(15.0, 15.0)),
                                Icon::Project,
                                if selected { t.accent } else { t.text2 },
                                1.4,
                            );
                            paint_elided(
                                p,
                                Rect::from_min_max(pos2(rect.left() + 34.0, rect.top() + 8.0), pos2(rect.right() - 10.0, rect.top() + 26.0)),
                                &project.name,
                                font_medium(13.0),
                                t.text,
                                ui.ctx(),
                            );
                            paint_elided(
                                p,
                                Rect::from_min_max(pos2(rect.left() + 34.0, rect.top() + 28.0), pos2(rect.right() - 10.0, rect.top() + 45.0)),
                                if project.description.trim().is_empty() { "No description" } else { project.description.trim() },
                                font_regular(11.0),
                                t.text3,
                                ui.ctx(),
                            );
                            p.text(
                                pos2(rect.left() + 34.0, rect.top() + 52.0),
                                Align2::LEFT_CENTER,
                                format!(
                                    "{} chat(s) · {} file(s){}",
                                    project.session_ids.len(),
                                    project.files.len(),
                                    if project.pinned { " · pinned" } else { "" }
                                ),
                                font_regular(10.0),
                                t.text3,
                            );
                            if resp.clicked() {
                                app.projects_selected = Some(project.id.clone());
                            }
                            ui.add_space(3.0);
                        }
                    });
            });
            ui.add_space(14.0);
            ui.allocate_ui_with_layout(vec2(detail_w, full_h), Layout::top_down(Align::Min), |ui| {
                let Some(project) = selected else {
                    ui.label(RichText::new("Select a project to open it.").font(font_regular(12.5)).color(t.text2));
                    return;
                };
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&project.name).font(font_medium(17.0)).color(t.text));
                            if project.pinned {
                                chip(ui, t, "pinned");
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if button(ui, t, "Delete", None, false).clicked() {
                                    delete_project = Some(project.id.clone());
                                }
                                if button(ui, t, "Edit", None, false).clicked() {
                                    edit_project = Some(project.id.clone());
                                }
                                if button(ui, t, if project.pinned { "Unpin" } else { "Pin" }, Some(Icon::Pin), false).clicked() {
                                    toggle_pin = Some(project.id.clone());
                                }
                                if button(ui, t, "New chat", Some(Icon::Message), true).clicked() {
                                    open_project_chat = Some(project.id.clone());
                                }
                            });
                        });
                        ui.add_space(3.0);
                        if !project.description.trim().is_empty() {
                            ui.label(RichText::new(&project.description).font(font_regular(12.5)).color(t.text2));
                        }
                        ui.add_space(8.0);
                        hairline(ui, t);
                        ui.add_space(8.0);
                        ui.label(RichText::new("Custom instructions").font(font_medium(12.5)).color(t.text2));
                        egui::Frame::new()
                            .fill(t.code_bg)
                            .stroke(Stroke::new(1.0, t.border))
                            .corner_radius(10)
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let text = if project.instructions.trim().is_empty() {
                                    "No custom instructions yet — click Edit or ask a co-work agent to add them.".to_string()
                                } else {
                                    truncate(project.instructions.trim(), 3000)
                                };
                                ui.add(
                                    egui::Label::new(RichText::new(text).font(font_mono(11.5)).color(t.text2))
                                        .wrap()
                                        .selectable(true),
                                );
                            });

                        ui.add_space(10.0);
                        ui.label(RichText::new(format!("Knowledge files ({})", project.files.len())).font(font_medium(12.5)).color(t.text2));
                        if project.files.is_empty() {
                            ui.label(RichText::new("No files yet. Add notes, specs or reference material below.").font(font_regular(11.5)).color(t.text3));
                        }
                        ScrollArea::vertical()
                            .id_salt(("ann-project-files", &project.id))
                            .max_height(140.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for file in &project.files {
                                    egui::Frame::new()
                                        .fill(t.card_soft)
                                        .stroke(Stroke::new(1.0, t.border))
                                        .corner_radius(8)
                                        .inner_margin(Margin::symmetric(10, 7))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new(&file.name).font(font_medium(12.0)).color(t.text));
                                                ui.label(
                                                    RichText::new(format!("{} chars", file.content.chars().count()))
                                                        .font(font_regular(10.5))
                                                        .color(t.text3),
                                                );
                                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                    if button(ui, t, "Remove", None, false).clicked() {
                                                        remove_file = Some((project.id.clone(), file.id.clone()));
                                                    }
                                                });
                                            });
                                            if !file.content.trim().is_empty() {
                                                ui.label(
                                                    RichText::new(truncate(file.content.trim(), 160).replace('\n', " "))
                                                        .font(font_mono(10.5))
                                                        .color(t.text3),
                                                );
                                            }
                                        });
                                    ui.add_space(4.0);
                                }
                            });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            text_field(ui, t, &mut app.project_file_name, "File name (e.g. brand-notes.md)", 170.0);
                            ui.add_space(4.0);
                            if button(ui, t, "Add file", Some(Icon::Plus), false).clicked() {
                                add_file = true;
                            }
                        });
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(t.input_bg)
                            .stroke(Stroke::new(1.0, t.border_strong))
                            .corner_radius(10)
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    TextEdit::multiline(&mut app.project_file_content)
                                        .frame(false)
                                        .font(font_regular(11.5))
                                        .text_color(t.text)
                                        .hint_text(RichText::new("Paste file content or notes to add to this project's knowledge...").font(font_regular(11.5)).color(t.text3))
                                        .desired_width(ui.available_width())
                                        .desired_rows(2)
                                        .margin(Margin::ZERO),
                                );
                            });
                        if !app.project_file_error.is_empty() {
                            ui.add_space(3.0);
                            ui.label(RichText::new(&app.project_file_error).font(font_regular(11.5)).color(t.danger));
                        }

                        ui.add_space(10.0);
                        ui.label(RichText::new(format!("Project chats ({})", project.session_ids.len())).font(font_medium(12.5)).color(t.text2));
                        if project.session_ids.is_empty() {
                            ui.label(RichText::new("No chats attached yet. Click New chat to start one with this project's context.").font(font_regular(11.5)).color(t.text3));
                        }
                        for sid in &project.session_ids {
                            let (title, updated) = app
                                .runtime
                                .sessions
                                .get(sid)
                                .map(|r| (r.title.unwrap_or_else(|| r.id.clone()), r.updated_at.format("%b %d %H:%M").to_string()))
                                .unwrap_or_else(|_| (sid.clone(), "missing".into()));
                            egui::Frame::new()
                                .fill(t.card_soft)
                                .stroke(Stroke::new(1.0, t.border))
                                .corner_radius(8)
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(truncate(&title, 50)).font(font_regular(12.0)).color(t.text));
                                        ui.label(RichText::new(updated).font(font_regular(10.5)).color(t.text3));
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if button(ui, t, "Open", None, false).clicked() {
                                                open_session_link = Some(sid.clone());
                                            }
                                            if button(ui, t, "Detach", None, false).clicked() {
                                                detach_session = Some((project.id.clone(), sid.clone()));
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });
            });
        });
    });

    if new_project {
        app.project_form_open = true;
        app.project_form_editing = None;
        app.project_form_name.clear();
        app.project_form_description.clear();
        app.project_form_instructions.clear();
        app.project_form_error.clear();
    }
    if let Some(edit_id) = edit_project {
        if let Some(project) = app.runtime.projects.get(&edit_id) {
            app.project_form_open = true;
            app.project_form_editing = Some(project.id.clone());
            app.project_form_name = project.name.clone();
            app.project_form_description = project.description.clone();
            app.project_form_instructions = project.instructions.clone();
            app.project_form_error.clear();
        }
    }
    if save_project {
        let name = app.project_form_name.trim().to_string();
        if name.is_empty() {
            app.project_form_error = "Project name is required".into();
        } else {
            let result = if let Some(id) = app.project_form_editing.clone() {
                app.runtime.projects.update(
                    &id,
                    Some(&name),
                    Some(&app.project_form_description),
                    Some(&app.project_form_instructions),
                    None,
                    None,
                )
            } else {
                app.runtime.projects.create(
                    &name,
                    &app.project_form_description,
                    &app.project_form_instructions,
                )
            };
            match result {
                Ok(project) => {
                    app.projects_selected = Some(project.id.clone());
                    app.project_form_open = false;
                    app.project_form_editing = None;
                    app.project_form_error.clear();
                    app.status = format!("Saved project {}", project.name);
                }
                Err(e) => app.project_form_error = format!("{e:#}"),
            }
        }
    }
    if cancel_project {
        app.project_form_open = false;
        app.project_form_editing = None;
        app.project_form_error.clear();
    }
    if let Some(id) = delete_project {
        match app.runtime.projects.delete(&id) {
            Ok(removed) => {
                app.projects_selected = None;
                app.status = format!("Deleted project {}", removed.name);
            }
            Err(e) => app.status = format!("Could not delete project: {e:#}"),
        }
    }
    if let Some(id) = toggle_pin {
        if let Some(project) = app.runtime.projects.get(&id) {
            let _ = app
                .runtime
                .projects
                .update(&id, None, None, None, Some(!project.pinned), None);
            app.status = format!(
                "Project {} {}",
                project.name,
                if project.pinned { "unpinned" } else { "pinned" }
            );
        }
    }
    if let Some(id) = open_project_chat {
        app.new_project_chat(&id);
    }
    if add_file {
        let content = app.project_file_content.clone();
        if content.trim().is_empty() {
            app.project_file_error = "Enter file content before adding it".into();
        } else if let Some(id) = app.projects_selected.clone() {
            let name = if app.project_file_name.trim().is_empty() {
                "notes.md".to_string()
            } else {
                app.project_file_name.trim().to_string()
            };
            match app.runtime.projects.add_file(&id, &name, &content, None) {
                Ok(file) => {
                    app.project_file_name.clear();
                    app.project_file_content.clear();
                    app.project_file_error.clear();
                    app.status = format!("Added project file {}", file.name);
                }
                Err(e) => app.project_file_error = format!("{e:#}"),
            }
        }
    }
    if let Some((pid, fid)) = remove_file {
        match app.runtime.projects.remove_file(&pid, &fid) {
            Ok(()) => app.status = "Removed project file".into(),
            Err(e) => app.status = format!("Could not remove file: {e:#}"),
        }
    }
    if let Some((pid, sid)) = detach_session {
        let _ = app.runtime.projects.detach_session(&pid, &sid);
        app.status = "Detached chat from project".into();
    }
    if let Some(sid) = open_session_link {
        app.open_session(&sid);
    }
    let _ = ctx;
}

// ---------------------------------------------------------------------------
// Work
// ---------------------------------------------------------------------------

fn work_status_label(status: &str) -> &'static str {
    match status {
        "in_progress" => "In progress",
        "review" => "Review",
        "done" => "Done",
        _ => "Backlog",
    }
}

pub fn work_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let items = app.runtime.work_items.list();
    let projects = app.runtime.projects.list();
    let presets = app.runtime.agent_presets.list();
    let counts = app.runtime.work_items.counts();
    let mut new_item = false;
    let mut save_item = false;
    let mut cancel_form = false;
    let mut delete_item: Option<String> = None;
    let mut advance_item: Option<(String, String)> = None;
    let mut edit_item: Option<String> = None;
    let mut cowork_item: Option<String> = None;

    page_scroll(ui, t, "work", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Work").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("A Codex / OpenAI style work board: plan tasks, assign agents and launch co-work runs")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "New work item", Some(Icon::Plus), true).clicked() {
                    new_item = true;
                }
            });
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
            for (value, label) in [
                ("all", "All".to_string()),
                ("backlog", format!("Backlog {}", counts["backlog"])),
                (
                    "in_progress",
                    format!("In progress {}", counts["in_progress"]),
                ),
                ("review", format!("Review {}", counts["review"])),
                ("done", format!("Done {}", counts["done"])),
            ] {
                if selectable_pill(ui, t, &label, app.work_filter_status == value) {
                    app.work_filter_status = value.to_string();
                }
            }
            ui.add_space(8.0);
            text_field(ui, t, &mut app.work_search, "Search work items", 200.0);
        });

        if app.work_form_open {
            ui.add_space(12.0);
            let title = if app.work_form_editing.is_some() {
                "Edit work item"
            } else {
                "New work item"
            };
            let field_w = (ui.available_width() - 20.0).min(680.0).max(300.0);
            form_card(ui, t, title, |ui| {
                labeled_input(
                    ui,
                    t,
                    "Title",
                    &mut app.work_form_title,
                    "Ship the onboarding flow",
                    field_w,
                );
                labeled_multiline(
                    ui,
                    t,
                    "Description",
                    &mut app.work_form_description,
                    "What needs to happen, acceptance criteria and constraints...",
                    3,
                    field_w,
                );
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Status")
                                .font(font_regular(12.0))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let opts = ["Backlog", "In progress", "Review", "Done"];
                        let vals = ["backlog", "in_progress", "review", "done"];
                        let cur = vals
                            .iter()
                            .position(|v| *v == app.work_form_status)
                            .unwrap_or(0);
                        if let Some(sel) = segmented(ui, t, &opts, cur) {
                            app.work_form_status = vals[sel].to_string();
                        }
                        ui.add_space(6.0);
                    });
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Priority")
                                .font(font_regular(12.0))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let opts = ["Low", "Medium", "High"];
                        let vals = ["low", "medium", "high"];
                        let cur = vals
                            .iter()
                            .position(|v| *v == app.work_form_priority)
                            .unwrap_or(1);
                        if let Some(sel) = segmented(ui, t, &opts, cur) {
                            app.work_form_priority = vals[sel].to_string();
                        }
                        ui.add_space(6.0);
                    });
                });
                ui.horizontal(|ui| {
                    let combo_w = ((ui.available_width() - 30.0) / 3.0).clamp(150.0, 220.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Project")
                                .font(font_regular(12.0))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let mut opts = vec!["(no project)".to_string()];
                        opts.extend(projects.iter().map(|p| p.name.clone()));
                        let current = projects
                            .iter()
                            .find(|p| p.id == app.work_form_project_id)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| "(no project)".into());
                        if let Some(sel) =
                            combo_string(ui, t, "work-form-project", &current, &opts, combo_w)
                        {
                            app.work_form_project_id = if sel == "(no project)" {
                                String::new()
                            } else {
                                projects
                                    .iter()
                                    .find(|p| p.name == sel)
                                    .map(|p| p.id.clone())
                                    .unwrap_or_default()
                            };
                        }
                        ui.add_space(6.0);
                    });
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Agent preset")
                                .font(font_regular(12.0))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let mut opts = vec!["(default preset)".to_string()];
                        opts.extend(presets.iter().map(|p| p.name.clone()));
                        let current = presets
                            .iter()
                            .find(|p| p.id == app.work_form_preset_id)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| "(default preset)".into());
                        if let Some(sel) =
                            combo_string(ui, t, "work-form-preset", &current, &opts, combo_w)
                        {
                            app.work_form_preset_id = if sel == "(default preset)" {
                                String::new()
                            } else {
                                presets
                                    .iter()
                                    .find(|p| p.name == sel)
                                    .map(|p| p.id.clone())
                                    .unwrap_or_default()
                            };
                        }
                        ui.add_space(6.0);
                    });
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Model")
                                .font(font_regular(12.0))
                                .color(t.text2),
                        );
                        ui.add_space(2.0);
                        let mut opts = vec!["(default model)".to_string()];
                        opts.extend(app.models.clone());
                        if !app.work_form_model.trim().is_empty()
                            && !opts.contains(&app.work_form_model)
                        {
                            opts.push(app.work_form_model.clone());
                        }
                        let current = if app.work_form_model.trim().is_empty() {
                            "(default model)".to_string()
                        } else {
                            app.work_form_model.clone()
                        };
                        if let Some(sel) =
                            combo_string(ui, t, "work-form-model", &current, &opts, combo_w)
                        {
                            app.work_form_model = if sel.starts_with('(') {
                                String::new()
                            } else {
                                sel
                            };
                        }
                        ui.add_space(6.0);
                    });
                });
                labeled_multiline(
                    ui,
                    t,
                    "Notes",
                    &mut app.work_form_notes,
                    "Progress notes, blockers, links or decisions...",
                    2,
                    field_w,
                );
                if !app.work_form_error.is_empty() {
                    ui.label(
                        RichText::new(&app.work_form_error)
                            .font(font_regular(12.0))
                            .color(t.danger),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    if button(
                        ui,
                        t,
                        if app.work_form_editing.is_some() {
                            "Save item"
                        } else {
                            "Create item"
                        },
                        Some(Icon::Check),
                        true,
                    )
                    .clicked()
                    {
                        save_item = true;
                    }
                    if button(ui, t, "Cancel", Some(Icon::X), false).clicked() {
                        cancel_form = true;
                    }
                });
            });
        }

        ui.add_space(14.0);
        let q = app.work_search.trim().to_lowercase();
        let filtered: Vec<crate::work::WorkItem> = items
            .iter()
            .filter(|w| app.work_filter_status == "all" || w.status == app.work_filter_status)
            .filter(|w| {
                q.is_empty()
                    || w.title.to_lowercase().contains(&q)
                    || w.description.to_lowercase().contains(&q)
                    || w.notes.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        if filtered.is_empty() {
            egui::Frame::new()
                .fill(t.card_soft)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(if items.is_empty() { "No work items yet" } else { "No work items match this filter" })
                                .font(font_medium(14.0))
                                .color(t.text),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Create a work item, assign a project/preset/model, then click Co-work to launch an autonomous agent on it. Agents can also update items with work_manager.")
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                    });
                });
        } else {
            let cols = 4;
            let gap = 10.0;
            let col_w = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32 - 2.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for status in crate::work::STATUSES {
                    let col_items: Vec<&crate::work::WorkItem> =
                        filtered.iter().filter(|w| w.status == *status).collect();
                    ui.allocate_ui_with_layout(
                        vec2(col_w, 10.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(col_w);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(work_status_label(status))
                                        .font(font_medium(13.0))
                                        .color(t.text),
                                );
                                chip(ui, t, &format!("{}", col_items.len()));
                            });
                            ui.add_space(4.0);
                            for item in &col_items {
                                egui::Frame::new()
                                    .fill(t.card)
                                    .stroke(Stroke::new(1.0, t.border))
                                    .corner_radius(11)
                                    .inner_margin(Margin::same(11))
                                    .show(ui, |ui| {
                                        ui.set_width(col_w - 22.0);
                                        ui.label(
                                            RichText::new(&item.title)
                                                .font(font_medium(13.0))
                                                .color(t.text),
                                        );
                                        ui.add_space(3.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                                            chip(ui, t, &item.priority);
                                            if let Some(pid) = &item.project_id {
                                                if let Some(project) =
                                                    projects.iter().find(|p| &p.id == pid)
                                                {
                                                    chip(ui, t, &project.name);
                                                }
                                            }
                                            if let Some(m) = &item.model {
                                                chip(ui, t, m);
                                            }
                                            if let Some(rid) = &item.cowork_run_id {
                                                let run_status = app
                                                    .runtime
                                                    .cowork
                                                    .get(rid)
                                                    .map(|r| r.status)
                                                    .unwrap_or_else(|| "run".into());
                                                chip(ui, t, &format!("co-work: {}", run_status));
                                            }
                                        });
                                        if !item.description.trim().is_empty() {
                                            ui.add_space(3.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(truncate(
                                                        item.description.trim(),
                                                        160,
                                                    ))
                                                    .font(font_regular(11.5))
                                                    .color(t.text2),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !item.notes.trim().is_empty() {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(truncate(
                                                    &item.notes.trim().replace('\n', " "),
                                                    100,
                                                ))
                                                .font(font_regular(10.5))
                                                .color(t.text3),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                                            if button(ui, t, "Co-work", Some(Icon::Cowork), false)
                                                .clicked()
                                            {
                                                cowork_item = Some(item.id.clone());
                                            }
                                            if button(ui, t, "Edit", None, false).clicked() {
                                                edit_item = Some(item.id.clone());
                                            }
                                            if item.status != "done" {
                                                let next = match item.status.as_str() {
                                                    "backlog" => "in_progress",
                                                    "in_progress" => "review",
                                                    _ => "done",
                                                };
                                                if icon_button(
                                                    ui,
                                                    t,
                                                    Icon::ChevronRight,
                                                    28.0,
                                                    Some(t.text2),
                                                )
                                                .on_hover_text(format!(
                                                    "Move to {}",
                                                    work_status_label(next)
                                                ))
                                                .clicked()
                                                {
                                                    advance_item =
                                                        Some((item.id.clone(), next.to_string()));
                                                }
                                            }
                                            if icon_button(ui, t, Icon::Trash, 28.0, Some(t.text3))
                                                .on_hover_text("Delete work item")
                                                .clicked()
                                            {
                                                delete_item = Some(item.id.clone());
                                            }
                                        });
                                    });
                                ui.add_space(7.0);
                            }
                            if col_items.is_empty() {
                                ui.label(
                                    RichText::new("Nothing here yet")
                                        .font(font_regular(11.0))
                                        .color(t.text3),
                                );
                            }
                        },
                    );
                }
            });
        }
    });

    if new_item {
        app.work_form_open = true;
        app.work_form_editing = None;
        app.work_form_title.clear();
        app.work_form_description.clear();
        app.work_form_status = "backlog".into();
        app.work_form_priority = "medium".into();
        app.work_form_project_id.clear();
        app.work_form_preset_id.clear();
        app.work_form_model.clear();
        app.work_form_notes.clear();
        app.work_form_error.clear();
    }
    if let Some(id) = edit_item {
        if let Some(item) = app.runtime.work_items.get(&id) {
            app.work_form_open = true;
            app.work_form_editing = Some(item.id.clone());
            app.work_form_title = item.title.clone();
            app.work_form_description = item.description.clone();
            app.work_form_status = item.status.clone();
            app.work_form_priority = item.priority.clone();
            app.work_form_project_id = item.project_id.clone().unwrap_or_default();
            app.work_form_preset_id = item.preset_id.clone().unwrap_or_default();
            app.work_form_model = item.model.clone().unwrap_or_default();
            app.work_form_notes = item.notes.clone();
            app.work_form_error.clear();
        }
    }
    if save_item {
        let title = app.work_form_title.trim().to_string();
        if title.is_empty() {
            app.work_form_error = "Work item title is required".into();
        } else {
            let result = if let Some(id) = app.work_form_editing.clone() {
                app.runtime.work_items.update(
                    &id,
                    Some(&title),
                    Some(&app.work_form_description),
                    Some(&app.work_form_status),
                    Some(&app.work_form_priority),
                    Some(&app.work_form_project_id),
                    app.work_form_project_id.trim().is_empty(),
                    Some(&app.work_form_preset_id),
                    Some(&app.work_form_model),
                    Some(&app.work_form_notes),
                )
            } else {
                app.runtime.work_items.create(
                    &title,
                    &app.work_form_description,
                    &app.work_form_status,
                    &app.work_form_priority,
                    if app.work_form_project_id.trim().is_empty() {
                        None
                    } else {
                        Some(app.work_form_project_id.as_str())
                    },
                    if app.work_form_preset_id.trim().is_empty() {
                        None
                    } else {
                        Some(app.work_form_preset_id.as_str())
                    },
                    if app.work_form_model.trim().is_empty() {
                        None
                    } else {
                        Some(app.work_form_model.as_str())
                    },
                    &app.work_form_notes,
                )
            };
            match result {
                Ok(item) => {
                    app.work_selected = Some(item.id.clone());
                    app.work_form_open = false;
                    app.work_form_editing = None;
                    app.work_form_error.clear();
                    app.status = format!("Saved work item {}", item.title);
                }
                Err(e) => app.work_form_error = format!("{e:#}"),
            }
        }
    }
    if cancel_form {
        app.work_form_open = false;
        app.work_form_editing = None;
        app.work_form_error.clear();
    }
    if let Some(id) = delete_item {
        match app.runtime.work_items.delete(&id) {
            Ok(removed) => app.status = format!("Deleted work item {}", removed.title),
            Err(e) => app.status = format!("Could not delete work item: {e:#}"),
        }
    }
    if let Some((id, status)) = advance_item {
        match app.runtime.work_items.set_status(&id, &status) {
            Ok(item) => {
                app.status = format!("{} → {}", item.title, work_status_label(&item.status))
            }
            Err(e) => app.status = format!("Could not update status: {e:#}"),
        }
    }
    if let Some(id) = cowork_item {
        if let Some(item) = app.runtime.work_items.get(&id) {
            app.cowork_app = "work".into();
            app.cowork_title = item.title.clone();
            app.cowork_goal = if item.description.trim().is_empty() {
                item.title.clone()
            } else {
                format!(
                    "{}\\n\\nProject/status: {}{}",
                    item.description.trim(),
                    item.status,
                    if item.notes.trim().is_empty() {
                        String::new()
                    } else {
                        format!("\\nNotes: {}", item.notes.trim())
                    }
                )
            };
            app.cowork_work_item_id = item.id.clone();
            app.cowork_project_id = item.project_id.clone().unwrap_or_default();
            app.cowork_preset_id = item
                .preset_id
                .clone()
                .unwrap_or_else(|| app.agent_preset_id.clone());
            app.cowork_model = item.model.clone().unwrap_or_default();
            app.cowork_selected = None;
            app.tab = Tab::Cowork;
            app.status = format!(
                "Co-work ready for work item {} — press Start co-work run",
                item.title
            );
        }
    }
    let _ = ctx;
}

// ---------------------------------------------------------------------------
// Design Studio
// ---------------------------------------------------------------------------

fn parse_hex_color(hex: &str, fallback: Color32) -> Color32 {
    let h = hex.trim().trim_start_matches('#');
    let parse = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        6 => {
            if let (Some(r), Some(g), Some(b)) = (parse(&h[0..2]), parse(&h[2..4]), parse(&h[4..6]))
            {
                Color32::from_rgb(r, g, b)
            } else {
                fallback
            }
        }
        3 => {
            if let (Some(r), Some(g), Some(b)) = (parse(&h[0..1]), parse(&h[1..2]), parse(&h[2..3]))
            {
                Color32::from_rgb(r * 17, g * 17, b * 17)
            } else {
                fallback
            }
        }
        _ => fallback,
    }
}

fn clip_text(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        s.to_string()
    } else if max <= 1 {
        String::new()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

fn paint_design_preview(ui: &mut Ui, t: &Theme, design: &crate::design::Design) {
    let width = ui.available_width().max(320.0);
    let height = 290.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let p = ui.painter().with_clip_rect(rect);
    let dark = matches!(design.style.as_str(), "dark" | "glass");
    let bg = match design.style.as_str() {
        "dark" => Color32::from_rgb(0x0b, 0x10, 0x20),
        "glass" => Color32::from_rgb(0x0f, 0x17, 0x2a),
        "bold" => Color32::from_rgb(0xff, 0xf7, 0xed),
        "editorial" => Color32::from_rgb(0xfa, 0xf7, 0xf2),
        _ => Color32::WHITE,
    };
    let fg = if dark {
        Color32::from_rgb(0xf8, 0xfa, 0xfc)
    } else {
        Color32::from_rgb(0x11, 0x18, 0x27)
    };
    let muted = if dark {
        Color32::from_rgb(0x94, 0xa3, 0xb8)
    } else {
        Color32::from_rgb(0x6b, 0x72, 0x80)
    };
    let card = if dark {
        Color32::from_rgb(0x12, 0x1a, 0x32)
    } else if design.style == "editorial" {
        Color32::from_rgb(0xff, 0xfd, 0xf9)
    } else {
        Color32::from_rgb(0xf9, 0xfa, 0xfb)
    };
    let border = if dark {
        Color32::from_rgb(0x24, 0x30, 0x4f)
    } else {
        Color32::from_rgb(0xd9, 0xd0, 0xc3)
    };
    let accent = parse_hex_color(&design.accent, ANN_ORANGE);
    p.rect_filled(rect, CornerRadius::same(14), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0, t.border_strong),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(16.0);
    let title = if design.title.trim().is_empty() {
        "Untitled Design"
    } else {
        design.title.trim()
    };
    let title_s = clip_text(title, 28);
    let title_s = title_s.as_str();
    let brief_s = clip_text(
        if design.brief.trim().is_empty() {
            "A clear, focused experience."
        } else {
            design.brief.trim()
        },
        60,
    );
    let brief_s = brief_s.as_str();

    match design.kind.as_str() {
        "mobile" => {
            let phone = Rect::from_center_size(rect.center(), vec2(150.0, 250.0));
            p.rect_filled(phone, CornerRadius::same(26), bg);
            p.rect_stroke(
                phone,
                CornerRadius::same(26),
                Stroke::new(3.0, fg),
                StrokeKind::Inside,
            );
            let px = phone.left() + 14.0;
            p.rect_filled(
                Rect::from_min_size(
                    pos2(phone.center().x - 22.0, phone.top() + 8.0),
                    vec2(44.0, 7.0),
                ),
                CornerRadius::same(4),
                fg,
            );
            p.text(
                pos2(px, phone.top() + 38.0),
                Align2::LEFT_CENTER,
                clip_text(title, 18),
                font_medium(16.0),
                fg,
            );
            p.text(
                pos2(px, phone.top() + 56.0),
                Align2::LEFT_CENTER,
                clip_text(design.brief.trim(), 28),
                font_regular(8.5),
                muted,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(px, phone.top() + 70.0), vec2(72.0, 20.0)),
                CornerRadius::same(10),
                accent,
            );
            p.text(
                pos2(px + 36.0, phone.top() + 80.0),
                Align2::CENTER_CENTER,
                "Get started",
                font_medium(8.0),
                Color32::WHITE,
            );
            for i in 0..2 {
                let cr = Rect::from_min_size(
                    pos2(px, phone.top() + 102.0 + i as f32 * 54.0),
                    vec2(phone.width() - 28.0, 46.0),
                );
                p.rect_filled(cr, CornerRadius::same(10), card);
                p.rect_stroke(
                    cr,
                    CornerRadius::same(10),
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                p.circle_filled(pos2(cr.left() + 16.0, cr.center().y), 7.0, accent);
                p.rect_filled(
                    Rect::from_min_size(pos2(cr.left() + 30.0, cr.top() + 12.0), vec2(64.0, 6.0)),
                    CornerRadius::same(3),
                    fg,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(cr.left() + 30.0, cr.top() + 24.0), vec2(46.0, 5.0)),
                    CornerRadius::same(2),
                    muted,
                );
            }
            p.rect_filled(
                Rect::from_min_size(
                    pos2(phone.left() + 12.0, phone.bottom() - 24.0),
                    vec2(phone.width() - 24.0, 1.0),
                ),
                CornerRadius::same(1),
                border,
            );
            for i in 0..4 {
                let x = phone.left() + 26.0 + i as f32 * 28.0;
                p.circle_filled(
                    pos2(x, phone.bottom() - 13.0),
                    4.0,
                    if i == 0 { accent } else { muted },
                );
            }
        }
        "dashboard" => {
            let side_w = 74.0;
            p.rect_filled(
                Rect::from_min_size(inner.min, vec2(side_w, inner.height())),
                CornerRadius::same(8),
                card,
            );
            p.circle_filled(pos2(inner.left() + 16.0, inner.top() + 18.0), 5.0, accent);
            p.text(
                pos2(inner.left() + 26.0, inner.top() + 18.0),
                Align2::LEFT_CENTER,
                "ANN",
                font_bold(9.5),
                fg,
            );
            for i in 0..4 {
                let y = inner.top() + 46.0 + i as f32 * 20.0;
                if i == 0 {
                    p.rect_filled(
                        Rect::from_min_size(
                            pos2(inner.left() + 8.0, y - 8.0),
                            vec2(side_w - 16.0, 16.0),
                        ),
                        CornerRadius::same(5),
                        accent,
                    );
                }
                p.rect_filled(
                    Rect::from_min_size(
                        pos2(inner.left() + 15.0, y - 3.0),
                        vec2(if i == 0 { 42.0 } else { 34.0 }, 6.0),
                    ),
                    CornerRadius::same(3),
                    if i == 0 { Color32::WHITE } else { muted },
                );
            }
            let mx = inner.left() + side_w + 14.0;
            let mw = inner.right() - mx - 4.0;
            p.text(
                pos2(mx, inner.top() + 15.0),
                Align2::LEFT_CENTER,
                title_s,
                font_medium(16.0),
                fg,
            );
            p.text(
                pos2(mx, inner.top() + 31.0),
                Align2::LEFT_CENTER,
                brief_s,
                font_regular(8.5),
                muted,
            );
            let sw = (mw - 16.0) / 3.0;
            for i in 0..3 {
                let r = Rect::from_min_size(
                    pos2(mx + i as f32 * (sw + 8.0), inner.top() + 46.0),
                    vec2(sw, 48.0),
                );
                p.rect_filled(r, CornerRadius::same(8), card);
                p.rect_stroke(
                    r,
                    CornerRadius::same(8),
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(r.left() + 8.0, r.top() + 10.0), vec2(24.0, 5.0)),
                    CornerRadius::same(2),
                    muted,
                );
                p.text(
                    pos2(r.left() + 8.0, r.top() + 29.0),
                    Align2::LEFT_CENTER,
                    ["12", "8", "5"][i],
                    font_medium(15.0),
                    fg,
                );
            }
            let chart = Rect::from_min_size(
                pos2(mx, inner.top() + 104.0),
                vec2(mw, inner.bottom() - inner.top() - 108.0),
            );
            p.rect_filled(chart, CornerRadius::same(8), card);
            p.rect_stroke(
                chart,
                CornerRadius::same(8),
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
            for i in 0..7 {
                let h = [22.0, 34.0, 28.0, 42.0, 36.0, 48.0, 32.0][i];
                let bw = (chart.width() - 56.0) / 7.0 * 0.55;
                let bx = chart.left() + 18.0 + i as f32 * ((chart.width() - 36.0) / 7.0);
                p.rect_filled(
                    Rect::from_min_size(pos2(bx, chart.bottom() - 12.0 - h), vec2(bw, h)),
                    CornerRadius::same(4),
                    if i == 5 {
                        accent
                    } else {
                        accent.gamma_multiply(0.55)
                    },
                );
            }
        }
        "pricing" => {
            p.text(
                pos2(inner.center().x, inner.top() + 18.0),
                Align2::CENTER_CENTER,
                title_s,
                font_medium(20.0),
                fg,
            );
            p.text(
                pos2(inner.center().x, inner.top() + 38.0),
                Align2::CENTER_CENTER,
                brief_s,
                font_regular(9.0),
                muted,
            );
            let cw = (inner.width() - 36.0) / 3.0;
            for i in 0..3 {
                let featured = i == 1;
                let top = inner.top() + if featured { 60.0 } else { 68.0 };
                let r = Rect::from_min_size(
                    pos2(inner.left() + 6.0 + i as f32 * (cw + 10.0), top),
                    vec2(cw, inner.bottom() - top - 8.0),
                );
                p.rect_filled(r, CornerRadius::same(10), card);
                p.rect_stroke(
                    r,
                    CornerRadius::same(10),
                    Stroke::new(
                        if featured { 2.0 } else { 1.0 },
                        if featured { accent } else { border },
                    ),
                    StrokeKind::Inside,
                );
                p.text(
                    pos2(r.left() + 12.0, r.top() + 18.0),
                    Align2::LEFT_CENTER,
                    ["Starter", "Pro", "Team"][i],
                    font_medium(11.0),
                    fg,
                );
                p.text(
                    pos2(r.left() + 12.0, r.top() + 42.0),
                    Align2::LEFT_CENTER,
                    ["$0", "$20", "$49"][i],
                    font_bold(20.0),
                    fg,
                );
                for line in 0..3 {
                    p.rect_filled(
                        Rect::from_min_size(
                            pos2(r.left() + 12.0, r.top() + 64.0 + line as f32 * 12.0),
                            vec2(cw - 28.0 - line as f32 * 6.0, 4.0),
                        ),
                        CornerRadius::same(2),
                        muted.gamma_multiply(0.7),
                    );
                }
                let btn = Rect::from_min_size(
                    pos2(r.left() + 10.0, r.bottom() - 30.0),
                    vec2(cw - 20.0, 20.0),
                );
                p.rect_filled(
                    btn,
                    CornerRadius::same(10),
                    if featured { accent } else { bg },
                );
                p.rect_stroke(
                    btn,
                    CornerRadius::same(10),
                    Stroke::new(1.0, if featured { accent } else { border }),
                    StrokeKind::Inside,
                );
                p.text(
                    btn.center(),
                    Align2::CENTER_CENTER,
                    if featured { "Choose Pro" } else { "Select" },
                    font_medium(8.0),
                    if featured { Color32::WHITE } else { fg },
                );
            }
        }
        "slide" => {
            let sw = (inner.width() * 0.78).min(420.0);
            let slide = Rect::from_center_size(rect.center(), vec2(sw, sw * 9.0 / 16.0));
            p.rect_filled(slide, CornerRadius::same(8), card);
            p.rect_stroke(
                slide,
                CornerRadius::same(8),
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
            p.circle_filled(
                pos2(slide.right() - 8.0, slide.top() + 6.0),
                34.0,
                accent.gamma_multiply(0.85),
            );
            p.text(
                pos2(slide.left() + 22.0, slide.top() + 32.0),
                Align2::LEFT_CENTER,
                "PRESENTATION",
                font_bold(8.0),
                accent,
            );
            p.text(
                pos2(slide.left() + 22.0, slide.top() + 62.0),
                Align2::LEFT_CENTER,
                clip_text(title, 24),
                font_medium(21.0),
                fg,
            );
            p.text(
                pos2(slide.left() + 22.0, slide.top() + 86.0),
                Align2::LEFT_CENTER,
                clip_text(design.brief.trim(), 44),
                font_regular(9.0),
                muted,
            );
            p.rect_filled(
                Rect::from_min_size(
                    pos2(slide.left() + 22.0, slide.bottom() - 26.0),
                    vec2(110.0, 4.0),
                ),
                CornerRadius::same(2),
                accent,
            );
            p.text(
                pos2(slide.left() + 22.0, slide.bottom() - 13.0),
                Align2::LEFT_CENTER,
                "Ann Harness · Design Studio",
                font_regular(7.5),
                muted,
            );
        }
        "component" => {
            p.text(
                pos2(inner.left() + 6.0, inner.top() + 18.0),
                Align2::LEFT_CENTER,
                title_s,
                font_medium(18.0),
                fg,
            );
            p.text(
                pos2(inner.left() + 6.0, inner.top() + 36.0),
                Align2::LEFT_CENTER,
                brief_s,
                font_regular(9.0),
                muted,
            );
            let cols = 2;
            let cw = (inner.width() - 12.0) / cols as f32;
            let ch = (inner.height() - 56.0) / 2.0;
            for i in 0..4 {
                let x = inner.left() + (i % cols) as f32 * (cw + 8.0);
                let y = inner.top() + 50.0 + (i / cols) as f32 * (ch + 8.0);
                let r = Rect::from_min_size(pos2(x, y), vec2(cw, ch - 8.0));
                p.rect_filled(r, CornerRadius::same(8), card);
                p.rect_stroke(
                    r,
                    CornerRadius::same(8),
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                match i {
                    0 => {
                        let b1 = Rect::from_min_size(
                            pos2(r.left() + 10.0, r.center().y - 10.0),
                            vec2(54.0, 20.0),
                        );
                        p.rect_filled(b1, CornerRadius::same(10), accent);
                        p.text(
                            b1.center(),
                            Align2::CENTER_CENTER,
                            "Primary",
                            font_medium(8.0),
                            Color32::WHITE,
                        );
                        let b2 = Rect::from_min_size(
                            pos2(r.left() + 70.0, r.center().y - 10.0),
                            vec2(54.0, 20.0),
                        );
                        p.rect_stroke(
                            b2,
                            CornerRadius::same(10),
                            Stroke::new(1.0, border),
                            StrokeKind::Inside,
                        );
                        p.text(
                            b2.center(),
                            Align2::CENTER_CENTER,
                            "Ghost",
                            font_medium(8.0),
                            fg,
                        );
                    }
                    1 => {
                        let f = Rect::from_min_size(
                            pos2(r.left() + 10.0, r.top() + 12.0),
                            vec2(cw - 26.0, 20.0),
                        );
                        p.rect_filled(f, CornerRadius::same(6), bg);
                        p.rect_stroke(
                            f,
                            CornerRadius::same(6),
                            Stroke::new(1.0, border),
                            StrokeKind::Inside,
                        );
                        p.text(
                            pos2(f.left() + 8.0, f.center().y),
                            Align2::LEFT_CENTER,
                            "you@example.com",
                            font_regular(8.0),
                            muted,
                        );
                    }
                    2 => {
                        for k in 0..3 {
                            let pr = Rect::from_min_size(
                                pos2(r.left() + 10.0 + k as f32 * 44.0, r.center().y - 7.0),
                                vec2(38.0, 14.0),
                            );
                            p.rect_filled(
                                pr,
                                CornerRadius::same(7),
                                if k == 1 {
                                    accent.gamma_multiply(0.25)
                                } else {
                                    card
                                },
                            );
                            p.rect_stroke(
                                pr,
                                CornerRadius::same(7),
                                Stroke::new(1.0, border),
                                StrokeKind::Inside,
                            );
                        }
                    }
                    _ => {
                        p.rect_filled(
                            Rect::from_min_size(
                                pos2(r.left() + 12.0, r.top() + 14.0),
                                vec2(cw * 0.5, 6.0),
                            ),
                            CornerRadius::same(3),
                            fg,
                        );
                        p.rect_filled(
                            Rect::from_min_size(
                                pos2(r.left() + 12.0, r.top() + 28.0),
                                vec2(cw - 34.0, 5.0),
                            ),
                            CornerRadius::same(2),
                            muted,
                        );
                        p.rect_filled(
                            Rect::from_min_size(
                                pos2(r.left() + 12.0, r.top() + 40.0),
                                vec2(cw - 48.0, 5.0),
                            ),
                            CornerRadius::same(2),
                            muted,
                        );
                    }
                }
            }
        }
        _ => {
            let nav = Rect::from_min_size(inner.min, vec2(inner.width(), 30.0));
            p.circle_filled(pos2(nav.left() + 12.0, nav.center().y), 5.0, accent);
            p.text(
                pos2(nav.left() + 22.0, nav.center().y),
                Align2::LEFT_CENTER,
                clip_text(title, 12),
                font_bold(9.5),
                fg,
            );
            for i in 0..3 {
                p.rect_filled(
                    Rect::from_min_size(
                        pos2(
                            nav.left() + nav.width() - 128.0 + i as f32 * 30.0,
                            nav.center().y - 3.0,
                        ),
                        vec2(22.0, 5.0),
                    ),
                    CornerRadius::same(2),
                    muted,
                );
            }
            let cta = Rect::from_min_size(
                pos2(nav.right() - 54.0, nav.center().y - 10.0),
                vec2(50.0, 20.0),
            );
            p.rect_filled(cta, CornerRadius::same(10), accent);
            p.text(
                cta.center(),
                Align2::CENTER_CENTER,
                "Start",
                font_medium(8.0),
                Color32::WHITE,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(inner.left(), nav.bottom()), vec2(inner.width(), 1.0)),
                CornerRadius::same(1),
                border,
            );

            let hero_cy = inner.top() + 98.0;
            p.text(
                pos2(inner.center().x, hero_cy - 34.0),
                Align2::CENTER_CENTER,
                "INTRODUCING",
                font_bold(8.0),
                accent,
            );
            p.text(
                pos2(inner.center().x, hero_cy - 6.0),
                Align2::CENTER_CENTER,
                title_s,
                font_medium(26.0),
                fg,
            );
            p.text(
                pos2(inner.center().x, hero_cy + 22.0),
                Align2::CENTER_CENTER,
                brief_s,
                font_regular(9.5),
                muted,
            );
            let b1 = Rect::from_min_size(
                pos2(inner.center().x - 92.0, hero_cy + 40.0),
                vec2(86.0, 24.0),
            );
            p.rect_filled(b1, CornerRadius::same(12), accent);
            p.text(
                b1.center(),
                Align2::CENTER_CENTER,
                "Start for free",
                font_medium(8.5),
                Color32::WHITE,
            );
            let b2 = Rect::from_min_size(
                pos2(inner.center().x + 6.0, hero_cy + 40.0),
                vec2(82.0, 24.0),
            );
            p.rect_stroke(
                b2,
                CornerRadius::same(12),
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
            p.text(
                b2.center(),
                Align2::CENTER_CENTER,
                "Watch demo",
                font_medium(8.5),
                fg,
            );

            let fw = (inner.width() - 24.0) / 3.0;
            for i in 0..3 {
                let r = Rect::from_min_size(
                    pos2(inner.left() + i as f32 * (fw + 12.0), inner.bottom() - 78.0),
                    vec2(fw, 72.0),
                );
                p.rect_filled(r, CornerRadius::same(10), card);
                p.rect_stroke(
                    r,
                    CornerRadius::same(10),
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                p.circle_filled(
                    pos2(r.left() + 16.0, r.top() + 18.0),
                    7.0,
                    accent.gamma_multiply(0.85),
                );
                p.rect_filled(
                    Rect::from_min_size(pos2(r.left() + 12.0, r.top() + 34.0), vec2(fw * 0.5, 6.0)),
                    CornerRadius::same(3),
                    fg,
                );
                p.rect_filled(
                    Rect::from_min_size(
                        pos2(r.left() + 12.0, r.top() + 48.0),
                        vec2(fw - 24.0, 4.0),
                    ),
                    CornerRadius::same(2),
                    muted,
                );
                p.rect_filled(
                    Rect::from_min_size(
                        pos2(r.left() + 12.0, r.top() + 57.0),
                        vec2(fw - 42.0, 4.0),
                    ),
                    CornerRadius::same(2),
                    muted,
                );
            }
        }
    }
    let _ = (muted, fg, bg, card, border, accent);
}

pub fn design_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let designs = app.runtime.designs.list();
    if designs.is_empty() {
        app.design_selected = None;
    } else if app.design_selected.is_none()
        || !designs
            .iter()
            .any(|d| Some(&d.id) == app.design_selected.as_ref())
    {
        app.design_selected = designs.first().map(|d| d.id.clone());
    }
    // Load the selected design into the editor fields when selection changes.
    if let Some(selected) = app.design_selected.clone() {
        if app.design_loaded_id.as_deref() != Some(selected.as_str()) {
            if let Some(d) = app.runtime.designs.get(&selected) {
                app.design_title = d.title.clone();
                app.design_brief = d.brief.clone();
                app.design_kind = d.kind.clone();
                app.design_style = d.style.clone();
                app.design_accent = d.accent.clone();
                app.design_html_edit = d.html.clone();
                app.design_notes_edit = d.notes.clone();
                app.design_error.clear();
                app.design_loaded_id = Some(d.id.clone());
            }
        }
    }
    let selected_design = app
        .design_selected
        .as_ref()
        .and_then(|id| designs.iter().find(|d| &d.id == id))
        .cloned();
    let mut generate = false;
    let mut generate_cowork = false;
    let mut refine_cowork: Option<String> = None;
    let mut save_fields = false;
    let mut save_html = false;
    let mut delete_design: Option<String> = None;
    let mut open_preview: Option<String> = None;
    let mut copy_html = false;

    page_scroll(ui, t, "design", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Design Studio").font(font_medium(22.0)).color(t.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("A specialized Claude-Design-style workspace: generate landing pages, dashboards, mobile flows, pricing, slides and components with live HTML previews")
                        .font(font_regular(13.0))
                        .color(t.text2),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                chip(ui, t, &format!("{} design(s)", designs.len()));
            });
        });

        ui.add_space(14.0);
        let form_w = (ui.available_width() - 20.0).min(760.0).max(320.0);
        form_card(ui, t, "Generate a new design", |ui| {
            labeled_input(
                ui,
                t,
                "Title",
                &mut app.design_new_title,
                "Ann Harness Launch",
                form_w,
            );
            labeled_multiline(
                ui,
                t,
                "Brief / content",
                &mut app.design_new_brief,
                "Describe the audience, message, features and call to action for this design...",
                2,
                form_w,
            );
            ui.horizontal(|ui| {
                let combo_w = ((ui.available_width() - 40.0) / 3.0).clamp(150.0, 220.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Kind")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let kinds = crate::design::KINDS
                        .iter()
                        .map(|k| k.to_string())
                        .collect::<Vec<_>>();
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "design-new-kind",
                        &app.design_new_kind,
                        &kinds,
                        combo_w,
                    ) {
                        app.design_new_kind = sel;
                    }
                    ui.add_space(6.0);
                });
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Style")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    let styles = crate::design::STYLES
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>();
                    if let Some(sel) = combo_string(
                        ui,
                        t,
                        "design-new-style",
                        &app.design_new_style,
                        &styles,
                        combo_w,
                    ) {
                        app.design_new_style = sel;
                    }
                    ui.add_space(6.0);
                });
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Accent color")
                            .font(font_regular(12.0))
                            .color(t.text2),
                    );
                    ui.add_space(2.0);
                    text_field(ui, t, &mut app.design_new_accent, "#ff5a1f", 110.0);
                    ui.add_space(6.0);
                });
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.add_space(20.0);
                    if let Some(hex) =
                        selectable_pill(ui, t, "Orange", app.design_new_accent == "#ff5a1f")
                            .then_some("#ff5a1f")
                    {
                        app.design_new_accent = hex.into();
                    }
                    if let Some(hex) =
                        selectable_pill(ui, t, "Blue", app.design_new_accent == "#2563eb")
                            .then_some("#2563eb")
                    {
                        app.design_new_accent = hex.into();
                    }
                });
                ui.vertical(|ui| {
                    ui.add_space(20.0);
                    if let Some(hex) =
                        selectable_pill(ui, t, "Teal", app.design_new_accent == "#0f766e")
                            .then_some("#0f766e")
                    {
                        app.design_new_accent = hex.into();
                    }
                    if let Some(hex) =
                        selectable_pill(ui, t, "Violet", app.design_new_accent == "#7c3aed")
                            .then_some("#7c3aed")
                    {
                        app.design_new_accent = hex.into();
                    }
                });
            });
            if !app.design_error.is_empty() {
                ui.label(
                    RichText::new(&app.design_error)
                        .font(font_regular(12.0))
                        .color(t.danger),
                );
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                if button(ui, t, "Generate design", Some(Icon::Sparkle), true).clicked() {
                    generate = true;
                }
                if button(
                    ui,
                    t,
                    "Generate with co-work agent",
                    Some(Icon::Cowork),
                    false,
                )
                .clicked()
                {
                    generate_cowork = true;
                }
                ui.label(
                    RichText::new("Creates HTML/CSS under .ann/designs/<id>/index.html")
                        .font(font_regular(11.0))
                        .color(t.text3),
                );
            });
        });

        section_caption(ui, t, &format!("Saved designs ({})", designs.len()));
        if designs.is_empty() {
            egui::Frame::new()
                .fill(t.card_soft)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(12)
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No designs yet").font(font_medium(14.0)).color(t.text));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Pick a kind, style and accent above and click Generate design — or hand it to an autonomous co-work agent to create and refine it for you.")
                                .font(font_regular(12.5))
                                .color(t.text2),
                        );
                    });
                });
            return;
        }

        let split = ui.available_width();
        let list_w = (split * 0.26).clamp(210.0, 280.0);
        let detail_w = split - list_w - 14.0;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(list_w, 600.0), Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical()
                    .id_salt("ann-designs-list")
                    .max_height(600.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for design in &designs {
                            let selected =
                                app.design_selected.as_deref() == Some(design.id.as_str());
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 62.0),
                                Sense::click(),
                            );
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            if selected {
                                p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                            } else if resp.hovered() {
                                p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                            }
                            let swatch = parse_hex_color(&design.accent, ANN_ORANGE);
                            p.rect_filled(
                                Rect::from_center_size(
                                    pos2(rect.left() + 17.0, rect.top() + 20.0),
                                    vec2(16.0, 16.0),
                                ),
                                CornerRadius::same(5),
                                swatch,
                            );
                            paint_elided(
                                p,
                                Rect::from_min_max(
                                    pos2(rect.left() + 32.0, rect.top() + 8.0),
                                    pos2(rect.right() - 8.0, rect.top() + 26.0),
                                ),
                                &design.title,
                                font_medium(12.5),
                                t.text,
                                ui.ctx(),
                            );
                            paint_elided(
                                p,
                                Rect::from_min_max(
                                    pos2(rect.left() + 32.0, rect.top() + 28.0),
                                    pos2(rect.right() - 8.0, rect.top() + 44.0),
                                ),
                                &design.brief,
                                font_regular(10.5),
                                t.text3,
                                ui.ctx(),
                            );
                            p.text(
                                pos2(rect.left() + 32.0, rect.top() + 52.0),
                                Align2::LEFT_CENTER,
                                format!("{} · {}", design.kind, design.style),
                                font_regular(9.5),
                                t.text3,
                            );
                            if resp.clicked() {
                                app.design_selected = Some(design.id.clone());
                            }
                            ui.add_space(3.0);
                        }
                    });
            });
            ui.add_space(14.0);
            ui.allocate_ui_with_layout(vec2(detail_w, 600.0), Layout::top_down(Align::Min), |ui| {
                let Some(design) = selected_design.clone() else {
                    ui.label(
                        RichText::new("Select a design to preview and edit it.")
                            .font(font_regular(12.5))
                            .color(t.text2),
                    );
                    return;
                };
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(12)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&design.title)
                                    .font(font_medium(15.0))
                                    .color(t.text),
                            );
                            chip(ui, t, &design.kind);
                            chip(ui, t, &design.style);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if button(ui, t, "Delete", None, false).clicked() {
                                    delete_design = Some(design.id.clone());
                                }
                                if button(ui, t, "Open in browser", Some(Icon::Globe), true)
                                    .clicked()
                                {
                                    open_preview = Some(design.id.clone());
                                }
                            });
                        });
                        ui.add_space(6.0);
                        paint_design_preview(ui, t, &design);
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 4.0);
                            if button(ui, t, "Copy HTML", Some(Icon::Copy), false).clicked() {
                                copy_html = true;
                            }
                            if button(
                                ui,
                                t,
                                "Refine with co-work agent",
                                Some(Icon::Cowork),
                                false,
                            )
                            .clicked()
                            {
                                refine_cowork = Some(design.id.clone());
                            }
                            ui.label(
                                RichText::new(format!(
                                    "Preview: {}",
                                    design.preview_path.clone().unwrap_or_else(|| app
                                        .runtime
                                        .designs
                                        .preview_path_for(&design.id)
                                        .display()
                                        .to_string())
                                ))
                                .font(font_mono(10.0))
                                .color(t.text3),
                            );
                        });
                        ui.add_space(10.0);
                        hairline(ui, t);
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Edit design & regenerate HTML")
                                .font(font_medium(12.5))
                                .color(t.text2),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let w = ((ui.available_width() - 30.0) / 2.0).max(150.0);
                            ui.vertical(|ui| {
                                labeled_input(
                                    ui,
                                    t,
                                    "Title",
                                    &mut app.design_title,
                                    "Landing page",
                                    w,
                                );
                            });
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                let kinds = crate::design::KINDS
                                    .iter()
                                    .map(|k| k.to_string())
                                    .collect::<Vec<_>>();
                                ui.label(
                                    RichText::new("Kind")
                                        .font(font_regular(12.0))
                                        .color(t.text2),
                                );
                                ui.add_space(2.0);
                                if let Some(sel) = combo_string(
                                    ui,
                                    t,
                                    "design-edit-kind",
                                    &app.design_kind,
                                    &kinds,
                                    w,
                                ) {
                                    app.design_kind = sel;
                                }
                                ui.add_space(6.0);
                            });
                        });
                        ui.horizontal(|ui| {
                            let w = ((ui.available_width() - 30.0) / 2.0).max(150.0);
                            ui.vertical(|ui| {
                                let styles = crate::design::STYLES
                                    .iter()
                                    .map(|s| s.to_string())
                                    .collect::<Vec<_>>();
                                ui.label(
                                    RichText::new("Style")
                                        .font(font_regular(12.0))
                                        .color(t.text2),
                                );
                                ui.add_space(2.0);
                                if let Some(sel) = combo_string(
                                    ui,
                                    t,
                                    "design-edit-style",
                                    &app.design_style,
                                    &styles,
                                    w,
                                ) {
                                    app.design_style = sel;
                                }
                                ui.add_space(6.0);
                            });
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                labeled_input(
                                    ui,
                                    t,
                                    "Accent",
                                    &mut app.design_accent,
                                    "#ff5a1f",
                                    w,
                                );
                            });
                        });
                        labeled_multiline(
                            ui,
                            t,
                            "Brief (used when regenerating)",
                            &mut app.design_brief,
                            "Design brief / content...",
                            2,
                            (ui.available_width() - 20.0).min(640.0),
                        );
                        ui.horizontal(|ui| {
                            if button(ui, t, "Save & regenerate HTML", Some(Icon::Refresh), true)
                                .clicked()
                            {
                                save_fields = true;
                            }
                            ui.label(
                                RichText::new(
                                    "Regenerates the HTML from title/brief/kind/style/accent.",
                                )
                                .font(font_regular(11.0))
                                .color(t.text3),
                            );
                        });
                        ui.add_space(8.0);
                        labeled_multiline(
                            ui,
                            t,
                            "HTML source (edit directly and save)",
                            &mut app.design_html_edit,
                            "<!doctype html> ...",
                            8,
                            (ui.available_width() - 20.0).min(640.0),
                        );
                        labeled_multiline(
                            ui,
                            t,
                            "Design notes",
                            &mut app.design_notes_edit,
                            "Rationale, variants or follow-ups...",
                            2,
                            (ui.available_width() - 20.0).min(640.0),
                        );
                        if button(ui, t, "Save HTML & notes", Some(Icon::Check), false).clicked() {
                            save_html = true;
                        }
                    });
            });
        });
    });

    if generate {
        match app.runtime.designs.create(
            &app.design_new_title,
            &app.design_new_brief,
            &app.design_new_kind,
            &app.design_new_style,
            &app.design_new_accent,
        ) {
            Ok(design) => {
                let path = app.runtime.designs.preview_path_for(&design.id);
                app.design_selected = Some(design.id.clone());
                app.design_loaded_id = None;
                app.design_new_title.clear();
                app.design_new_brief.clear();
                app.status = format!("Generated {} design at {}", design.kind, path.display());
            }
            Err(e) => app.design_error = format!("{e:#}"),
        }
    }
    if generate_cowork {
        let title = if app.design_new_title.trim().is_empty() {
            "Design Studio page".to_string()
        } else {
            app.design_new_title.trim().to_string()
        };
        let brief = if app.design_new_brief.trim().is_empty() {
            "Create a polished visual design for this project.".to_string()
        } else {
            app.design_new_brief.trim().to_string()
        };
        app.cowork_app = "design".into();
        app.cowork_title = format!("Design: {title}");
        app.cowork_goal = format!(
            "Create a polished {kind} design in style `{style}` with accent `{accent}` for: {brief}. Use the design_manager tool (kind={kind}, style={style}, accent={accent}) to generate it, then inspect and refine the resulting HTML/preview file under .ann/designs/<id>/index.html for production quality. Finish by reporting the design id and preview path.",
            kind = app.design_new_kind,
            style = app.design_new_style,
            accent = app.design_new_accent
        );
        app.cowork_project_id.clear();
        app.cowork_work_item_id.clear();
        app.cowork_selected = None;
        app.tab = Tab::Cowork;
        app.status = "Co-work ready for Design Studio — press Start co-work run".into();
    }
    if let Some(id) = refine_cowork {
        if let Some(design) = app.runtime.designs.get(&id) {
            app.cowork_app = "design".into();
            app.cowork_title = format!("Refine design: {}", design.title);
            app.cowork_goal = format!(
                "Refine the existing Design Studio artifact `{id}` ({} · {} style, accent {}). Brief: {}. Use design_manager to inspect it, improve the HTML/CSS and content for production quality, then save the updated HTML to design `{id}` and verify the preview file at {}.",
                design.kind,
                design.style,
                design.accent,
                design.brief,
                app.runtime.designs.preview_path_for(&design.id).display()
            );
            app.cowork_project_id.clear();
            app.cowork_work_item_id.clear();
            app.cowork_selected = None;
            app.tab = Tab::Cowork;
            app.status = "Co-work ready to refine the design — press Start co-work run".into();
        }
    }
    if save_fields {
        if let Some(id) = app.design_selected.clone() {
            match app.runtime.designs.update(
                &id,
                Some(&app.design_title),
                Some(&app.design_brief),
                Some(&app.design_kind),
                Some(&app.design_style),
                Some(&app.design_accent),
                None,
                Some(&app.design_notes_edit),
            ) {
                Ok(design) => {
                    app.design_loaded_id = None;
                    app.status = format!("Updated {} design HTML", design.title);
                }
                Err(e) => app.design_error = format!("{e:#}"),
            }
        }
    }
    if save_html {
        if let Some(id) = app.design_selected.clone() {
            match app.runtime.designs.update(
                &id,
                None,
                None,
                None,
                None,
                None,
                Some(&app.design_html_edit),
                Some(&app.design_notes_edit),
            ) {
                Ok(design) => {
                    app.design_loaded_id = Some(design.id.clone());
                    app.status = format!("Saved custom HTML for {}", design.title);
                }
                Err(e) => app.design_error = format!("{e:#}"),
            }
        }
    }
    if copy_html {
        if let Some(design) = selected_design.clone() {
            ctx.copy_text(design.html.clone());
            app.status = format!("Copied HTML for {}", design.title);
        }
    }
    if let Some(id) = open_preview {
        if let Some(design) = app.runtime.designs.get(&id) {
            match app.runtime.designs.write_preview_file(&design) {
                Ok(path) => {
                    let _ = std::process::Command::new("xdg-open")
                        .arg(&path)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                    app.status = format!("Opened design preview {}", path.display());
                }
                Err(e) => app.status = format!("Could not write preview: {e:#}"),
            }
        }
    }
    if let Some(id) = delete_design {
        match app.runtime.designs.delete(&id) {
            Ok(removed) => {
                app.design_selected = None;
                app.design_loaded_id = None;
                app.status = format!("Deleted design {}", removed.title);
            }
            Err(e) => app.status = format!("Could not delete design: {e:#}"),
        }
    }
}

// ---------------------------------------------------------------------------
// User-created sidebar apps (personalized pages)
// ---------------------------------------------------------------------------

pub fn sidebar_app_page(app: &mut IdeApp, ui: &mut Ui, _ctx: &egui::Context, t: &Theme) {
    let apps = app.runtime.sidebar_apps.list();
    if apps.is_empty() {
        page_scroll(ui, t, "sidebar-app-empty", |ui| {
            ui.label(
                RichText::new("No sidebar apps yet")
                    .font(font_medium(20.0))
                    .color(t.text),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Ask in Chat to create a todo list, tracker, notes page or UI visualization; it will appear here in the sidebar.",
                )
                .font(font_regular(13.0))
                .color(t.text2),
            );
            ui.add_space(10.0);
            if button(ui, t, "Back to Chat", Some(Icon::Message), true).clicked() {
                app.tab = Tab::Chat;
            }
        });
        return;
    }
    let selected_id = app
        .selected_sidebar_app
        .clone()
        .filter(|id| apps.iter().any(|a| &a.id == id))
        .unwrap_or_else(|| apps[0].id.clone());
    app.selected_sidebar_app = Some(selected_id.clone());
    let Some(app_data) = app.runtime.sidebar_apps.get(&selected_id) else {
        return;
    };

    let mut add_item = false;
    let mut toggle_item: Option<String> = None;
    let mut delete_item: Option<String> = None;
    let mut clear_completed = false;
    let mut open_preview = false;
    let mut delete_app = false;
    let mut back_to_chat = false;
    let mut new_filter: Option<String> = None;
    let filter = app.sidebar_app_filter.clone();
    let active_count = app_data.items.iter().filter(|i| !i.done).count();
    let total_count = app_data.items.len();
    let done_count = total_count.saturating_sub(active_count);
    let count_text = app_data
        .count_label
        .replace(
            "{count}",
            &active_count
                .max(if app_data.supports_done {
                    0
                } else {
                    total_count
                })
                .to_string(),
        )
        .replace("{total}", &total_count.to_string());

    page_scroll(ui, t, "sidebar-app-page", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(&app_data.name)
                        .font(font_medium(22.0))
                        .color(t.text),
                );
                if !app_data.description.trim().is_empty() {
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(&app_data.description)
                            .font(font_regular(13.0))
                            .color(t.text2),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, t, "Delete app", Some(Icon::Trash), false).clicked() {
                    delete_app = true;
                }
                if button(ui, t, "Back to Chat", Some(Icon::Message), false).clicked() {
                    back_to_chat = true;
                }
            });
        });
        ui.add_space(10.0);

        // Native checklist / collection section.
        if app_data.kind == "checklist" || !app_data.items.is_empty() || app_data.supports_done {
            form_card(ui, t, &format!("{}s", app_data.item_label), |ui| {
                ui.horizontal(|ui| {
                    let response = text_field(
                        ui,
                        t,
                        &mut app.sidebar_app_input,
                        &app_data.placeholder,
                        (ui.available_width() - 120.0).max(180.0),
                    );
                    let enter =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if button(ui, t, "Add", Some(Icon::Plus), true).clicked() || enter {
                        add_item = true;
                    }
                });
                if app_data.show_filters {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for (id, label) in [("all", "All"), ("active", "Active"), ("done", "Done")]
                        {
                            if selectable_pill(ui, t, label, filter == id) {
                                new_filter = Some(id.to_string());
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(&count_text)
                                    .font(font_regular(11.5))
                                    .color(t.text3),
                            );
                        });
                    });
                } else {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(&count_text)
                            .font(font_regular(11.5))
                            .color(t.text3),
                    );
                }
                ui.add_space(8.0);
                hairline(ui, t);
                ui.add_space(6.0);

                let visible: Vec<_> = app_data
                    .items
                    .iter()
                    .filter(|item| match filter.as_str() {
                        "active" => !item.done,
                        "done" => item.done,
                        _ => true,
                    })
                    .collect();
                if visible.is_empty() {
                    ui.label(
                        RichText::new(if total_count == 0 {
                            "Nothing added yet."
                        } else {
                            "No items match this filter."
                        })
                        .font(font_regular(12.5))
                        .color(t.text3),
                    );
                }
                for item in visible {
                    ui.push_id(("sidebar-app-item", &item.id), |ui| {
                        ui.horizontal(|ui| {
                            if app_data.supports_done {
                                let mut done = item.done;
                                if ui.checkbox(&mut done, "").changed() {
                                    toggle_item = Some(item.id.clone());
                                }
                            }
                            let text = RichText::new(&item.text)
                                .font(font_regular(13.5))
                                .color(if item.done { t.text3 } else { t.text });
                            let text = if item.done {
                                text.strikethrough()
                            } else {
                                text
                            };
                            ui.label(text);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(
                                    ui,
                                    t,
                                    Icon::Trash,
                                    26.0,
                                    Some(if item.done { t.text3 } else { t.text2 }),
                                )
                                .on_hover_text("Delete item")
                                .clicked()
                                {
                                    delete_item = Some(item.id.clone());
                                }
                            });
                        });
                        hairline(ui, t);
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if app_data.show_clear_completed
                        && app_data.supports_done
                        && done_count > 0
                        && button(ui, t, "Clear completed", None, false).clicked()
                    {
                        clear_completed = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} active · {} total",
                                active_count, total_count
                            ))
                            .font(font_regular(11.0))
                            .color(t.text3),
                        );
                    });
                });
            });
            ui.add_space(10.0);
        }

        // Persistent HTML/JS page section.
        if let Some(html) = &app_data.html {
            form_card(ui, t, "Visual page", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Self-contained HTML/JS · {} chars · saved under .ann/sidebar-apps/{}/index.html",
                        html.chars().count(),
                        app_data.id
                    ))
                    .font(font_regular(11.5))
                    .color(t.text3),
                );
                ui.add_space(8.0);
                if button(ui, t, "Open preview in browser", Some(Icon::Globe), true).clicked() {
                    open_preview = true;
                }
            });
        }
    });

    if let Some(filter) = new_filter {
        app.sidebar_app_filter = filter;
    }
    if add_item {
        let text = app.sidebar_app_input.trim().to_string();
        if text.is_empty() {
            app.status = "Type an item first".into();
        } else {
            match app.runtime.sidebar_apps.add_item(&selected_id, &text) {
                Ok(_) => {
                    app.sidebar_app_input.clear();
                    app.status = format!("Added item to {}", app_data.name);
                }
                Err(e) => app.status = format!("Could not add item: {e:#}"),
            }
        }
    }
    if let Some(item_id) = toggle_item {
        match app.runtime.sidebar_apps.toggle_item(&selected_id, &item_id) {
            Ok(_) => app.status = format!("Updated {}", app_data.name),
            Err(e) => app.status = format!("Could not update item: {e:#}"),
        }
    }
    if let Some(item_id) = delete_item {
        match app.runtime.sidebar_apps.delete_item(&selected_id, &item_id) {
            Ok(_) => app.status = format!("Deleted item from {}", app_data.name),
            Err(e) => app.status = format!("Could not delete item: {e:#}"),
        }
    }
    if clear_completed {
        match app.runtime.sidebar_apps.clear_completed(&selected_id) {
            Ok(_) => app.status = format!("Cleared completed items in {}", app_data.name),
            Err(e) => app.status = format!("Could not clear completed items: {e:#}"),
        }
    }
    if open_preview {
        match app.runtime.sidebar_apps.write_preview_file(&app_data) {
            Ok(path) => {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&path)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                app.status = format!("Opened sidebar app preview {}", path.display());
            }
            Err(e) => app.status = format!("Could not open preview: {e:#}"),
        }
    }
    if delete_app {
        match app.runtime.sidebar_apps.delete(&selected_id) {
            Ok(removed) => {
                app.selected_sidebar_app = None;
                app.sidebar_app_input.clear();
                app.sidebar_app_filter = "all".into();
                app.tab = Tab::Chat;
                app.status = format!("Deleted sidebar app {}", removed.name);
            }
            Err(e) => app.status = format!("Could not delete app: {e:#}"),
        }
    }
    if back_to_chat {
        app.tab = Tab::Chat;
    }
}
