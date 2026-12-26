//! Harness sidebar: brand header, New Session, primary nav, workspaces and
//! sessions, bottom "More" popover.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Pos2,
    Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder,
};
use egui::text::LayoutJob;
use std::sync::Arc;

use super::theme::*;
use super::widgets::*;
use super::*;

const SIDEBAR_W: f32 = 276.0;

fn row_response(ui: &mut Ui, id: Id, rect: Rect) -> egui::Response {
    ui.interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}

pub fn sidebar(app: &mut IdeApp, ctx: &egui::Context, t: &Theme) {
    let mut toggle_sidebar = false;
    let mut act_new_session = false;
    let mut open_session: Option<String> = None;
    let mut open_draft: Option<String> = None;
    let mut toggle_search = false;
    let mut toggle_more = false;
    let mut open_popover: Option<(Popover, Rect)> = None;
    let mut clicked_nav: Option<Tab> = None;
    let mut clicked_app: Option<String> = None;

    egui::SidePanel::left("harness-sidebar")
        .exact_width(SIDEBAR_W)
        .resizable(false)
        .frame(
            egui::Frame::new()
                .fill(t.sidebar)
                .inner_margin(Margin::same(0)),
        )
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter().clone();

            // Right hairline separating sidebar from the main canvas.
            p.line_segment(
                [
                    pos2(full.right() - 0.5, full.top()),
                    pos2(full.right() - 0.5, full.bottom()),
                ],
                Stroke::new(1.0, t.border),
            );

            // ---- Brand header -------------------------------------------------
            let header = Rect::from_min_size(full.min, vec2(SIDEBAR_W, 56.0));
            paint_ann_logo(
                &p,
                Rect::from_center_size(
                    pos2(header.left() + 30.0, header.center().y),
                    vec2(31.0, 31.0),
                ),
                t.text,
                ANN_ORANGE,
                t.sidebar,
            );
            let word_font = font_bold(19.0);
            let word = "ANN";
            let wg = ctx.fonts(|f| f.layout_no_wrap(word.to_owned(), word_font.clone(), t.text));
            let wx = header.left() + 52.0;
            p.galley(
                pos2(wx, header.center().y - wg.size().y / 2.0 - 0.5),
                wg.clone(),
                t.text,
            );
            let badge_x = wx + wg.size().x + 6.0;
            let badge_font = font_bold(9.0);
            let badge_h = 18.0;
            let badge_rect = badge(
                ctx,
                &p,
                pos2(badge_x, header.center().y - badge_h / 2.0 + 0.5),
                "HARNESS",
                badge_font,
                t.badge_fg,
                t.badge_bg,
                5.0,
                3.0,
                4,
            );
            let _ = badge_rect;
            let toggle_rect = Rect::from_min_size(
                pos2(header.right() - 42.0, header.center().y - 15.0),
                vec2(30.0, 30.0),
            );
            let tresp = row_response(ui, Id::new("harness-sidebar-toggle"), toggle_rect);
            if tresp.hovered() {
                p.rect_filled(toggle_rect, CornerRadius::same(8), t.row_hover);
            }
            paint_icon(
                &p,
                Rect::from_center_size(toggle_rect.center(), vec2(17.0, 17.0)),
                Icon::Sidebar,
                t.text2,
                1.5,
            );
            if tresp.clicked() {
                toggle_sidebar = true;
            }

            // ---- New Session button -------------------------------------------
            let new_rect =
                Rect::from_min_size(pos2(full.left() + 12.0, 66.0), vec2(SIDEBAR_W - 24.0, 40.0));
            let nresp = row_response(ui, Id::new("harness-new-session-btn"), new_rect);
            let nfill = if nresp.hovered() {
                t.row_hover
            } else if t.dark {
                Color32::from_rgb(0x23, 0x23, 0x25)
            } else {
                Color32::WHITE
            };
            p.rect_filled(new_rect, CornerRadius::same(12), nfill);
            p.rect_stroke(
                new_rect,
                CornerRadius::same(12),
                Stroke::new(1.0, t.border_strong),
                StrokeKind::Inside,
            );
            let label_font = font_medium(13.5);
            let lg = ctx
                .fonts(|f| f.layout_no_wrap("New Session".to_owned(), label_font.clone(), t.text));
            let content_w = 18.0 + 8.0 + lg.size().x;
            let start_x = new_rect.center().x - content_w / 2.0;
            paint_icon(
                &p,
                Rect::from_center_size(pos2(start_x + 9.0, new_rect.center().y), vec2(17.0, 17.0)),
                Icon::PlusCircle,
                t.text,
                1.5,
            );
            p.galley(
                pos2(start_x + 26.0, new_rect.center().y - lg.size().y / 2.0),
                lg,
                t.text,
            );
            if nresp.clicked() {
                act_new_session = true;
            }

            // ---- Primary nav --------------------------------------------------
            let nav_start = 112.0;
            let nav_row_h = 31.0;
            let nav: [(&str, Icon, Option<Tab>, bool); 8] = [
                ("Co-work", Icon::Cowork, Some(Tab::Cowork), false),
                ("Projects", Icon::Project, Some(Tab::Projects), false),
                ("Work", Icon::Work, Some(Tab::Work), false),
                ("Design", Icon::Design, Some(Tab::Design), false),
                ("Plugins", Icon::Plugins, Some(Tab::Plugins), false),
                ("Automation tasks", Icon::Clock, Some(Tab::Tasks), true),
                ("Code review", Icon::Branch, Some(Tab::Plans), true),
                ("More", Icon::GridDots, None, false),
            ];
            for (i, (label, icon, tab, pinned)) in nav.iter().enumerate() {
                let rect = Rect::from_min_size(
                    pos2(full.left() + 8.0, nav_start + i as f32 * nav_row_h),
                    vec2(SIDEBAR_W - 16.0, nav_row_h),
                );
                let selected = match tab {
                    Some(tb) => app.tab == *tb && !app.settings_open,
                    None => app.popover == Popover::More,
                };
                let resp = row_response(ui, Id::new(("harness-nav", i)), rect);
                if selected {
                    p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                } else if resp.hovered() {
                    p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                }
                let icon_center = pos2(rect.left() + 20.0, rect.center().y);
                paint_icon(
                    &p,
                    Rect::from_center_size(icon_center, vec2(17.0, 17.0)),
                    *icon,
                    t.text,
                    1.45,
                );
                p.text(
                    pos2(rect.left() + 38.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    *label,
                    font_regular(13.5),
                    t.text,
                );
                if *pinned {
                    paint_icon(
                        &p,
                        Rect::from_center_size(
                            pos2(rect.right() - 18.0, rect.center().y),
                            vec2(14.0, 14.0),
                        ),
                        Icon::Pin,
                        t.text3,
                        1.3,
                    );
                }
                if resp.clicked() {
                    match tab {
                        Some(tb) => clicked_nav = Some(*tb),
                        None => {
                            toggle_more = !(app.popover == Popover::More);
                        }
                    }
                }
            }

            // ---- Custom sidebar apps (personalized pages) ---------------------
            let mut y = nav_start + nav.len() as f32 * nav_row_h + 10.0;
            let sidebar_apps = app.runtime.sidebar_apps.list();
            if !sidebar_apps.is_empty() {
                let apps_header = Rect::from_min_size(pos2(full.left(), y), vec2(SIDEBAR_W, 24.0));
                p.text(
                    pos2(apps_header.left() + 16.0, apps_header.center().y),
                    Align2::LEFT_CENTER,
                    "Apps",
                    font_regular(12.0),
                    t.text2,
                );
                y += 24.0;
                for (i, custom) in sidebar_apps.iter().enumerate() {
                    let rect = Rect::from_min_size(
                        pos2(full.left() + 8.0, y + i as f32 * 30.0),
                        vec2(SIDEBAR_W - 16.0, 30.0),
                    );
                    let selected = app.tab == Tab::SidebarApp
                        && app.selected_sidebar_app.as_deref() == Some(custom.id.as_str())
                        && !app.settings_open;
                    let resp = row_response(ui, Id::new(("harness-sidebar-app", &custom.id)), rect);
                    if selected {
                        p.rect_filled(rect, CornerRadius::same(10), t.row_selected);
                    } else if resp.hovered() {
                        p.rect_filled(rect, CornerRadius::same(10), t.row_hover);
                    }
                    let icon = match custom.icon.to_ascii_lowercase().as_str() {
                        "check" | "todo" => Icon::Check,
                        "list" | "layers" => Icon::Layers,
                        "book" | "notes" => Icon::Book,
                        "code" => Icon::Code,
                        "design" => Icon::Design,
                        "globe" => Icon::Globe,
                        "work" => Icon::Work,
                        "message" => Icon::Message,
                        _ => Icon::Sparkle,
                    };
                    paint_icon(
                        &p,
                        Rect::from_center_size(
                            pos2(rect.left() + 20.0, rect.center().y),
                            vec2(16.0, 16.0),
                        ),
                        icon,
                        if selected { t.accent_text } else { t.text },
                        1.45,
                    );
                    paint_elided(
                        &p,
                        Rect::from_min_max(
                            pos2(rect.left() + 38.0, rect.top()),
                            pos2(rect.right() - 14.0, rect.bottom()),
                        ),
                        &custom.name,
                        font_regular(13.5),
                        t.text,
                        ctx,
                    );
                    if resp.clicked() {
                        clicked_app = Some(custom.id.clone());
                    }
                }
                y += sidebar_apps.len() as f32 * 30.0 + 10.0;
            } else {
                y += 2.0;
            }

            // ---- Workspaces header --------------------------------------------
            let ws_header = Rect::from_min_size(pos2(full.left(), y), vec2(SIDEBAR_W, 26.0));
            p.text(
                pos2(ws_header.left() + 16.0, ws_header.center().y),
                Align2::LEFT_CENTER,
                "Workspaces",
                font_regular(12.0),
                t.text2,
            );
            let tools = [Icon::Search, Icon::Sliders, Icon::FolderPlus];
            for (i, icon) in tools.iter().enumerate() {
                let center = pos2(
                    ws_header.right() - 32.0 - (2 - i) as f32 * 28.0,
                    ws_header.center().y,
                );
                let r = Rect::from_center_size(center, vec2(26.0, 26.0));
                let resp = row_response(ui, Id::new(("harness-ws-tool", i)), r);
                if resp.hovered() {
                    p.rect_filled(r, CornerRadius::same(7), t.row_hover);
                }
                if app.sidebar_search_open && i == 0 {
                    p.rect_filled(r, CornerRadius::same(7), t.row_selected);
                }
                paint_icon(
                    &p,
                    Rect::from_center_size(center, vec2(15.0, 15.0)),
                    *icon,
                    t.text2,
                    1.4,
                );
                if resp.clicked() {
                    match i {
                        0 => toggle_search = true,
                        1 => app.status = "Sessions are ordered by most recent activity".into(),
                        _ => act_new_session = true,
                    }
                }
            }
            y += 28.0;

            if app.sidebar_search_open {
                let srect =
                    Rect::from_min_size(pos2(full.left() + 12.0, y), vec2(SIDEBAR_W - 24.0, 36.0));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(srect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        text_field(
                            ui,
                            t,
                            &mut app.sidebar_search,
                            "Search sessions",
                            SIDEBAR_W - 44.0,
                        );
                    },
                );
                y += 42.0;
            }

            // ---- Workspace row ------------------------------------------------
            let ws_rect =
                Rect::from_min_size(pos2(full.left() + 8.0, y), vec2(SIDEBAR_W - 16.0, 30.0));
            let ws_resp = row_response(ui, Id::new("harness-workspace-row"), ws_rect);
            if ws_resp.hovered() {
                p.rect_filled(ws_rect, CornerRadius::same(8), t.row_hover);
            }
            let folder_col = t.accent;
            paint_icon(
                &p,
                Rect::from_center_size(
                    pos2(ws_rect.left() + 19.0, ws_rect.center().y),
                    vec2(17.0, 17.0),
                ),
                Icon::Folder,
                folder_col,
                1.5,
            );
            paint_elided(
                &p,
                Rect::from_min_max(
                    pos2(ws_rect.left() + 36.0, ws_rect.top()),
                    pos2(ws_rect.right() - 56.0, ws_rect.bottom()),
                ),
                "Default workspace",
                font_regular(13.5),
                t.text,
                ctx,
            );
            // trailing "..." and circle-plus icons
            for (i, icon) in [Icon::Ellipsis, Icon::PlusCircle].iter().enumerate() {
                let center = pos2(ws_rect.right() - 44.0 + i as f32 * 24.0, ws_rect.center().y);
                paint_icon(
                    &p,
                    Rect::from_center_size(center, vec2(15.0, 15.0)),
                    *icon,
                    t.text2,
                    1.4,
                );
            }
            if ws_resp.clicked() {
                open_popover = Some((Popover::Workspace, ws_rect));
            }
            y += 32.0;

            // ---- Sessions list ------------------------------------------------
            let bottom_more_h = 44.0;
            let sessions_rect = Rect::from_min_max(
                pos2(full.left(), y),
                pos2(full.right(), (full.bottom() - bottom_more_h).max(y + 40.0)),
            );
            let draft_selected = app.session_id.is_empty();
            let query = app.sidebar_search.trim().to_lowercase();
            let sessions: Vec<SessionRow> = app
                .sessions_list
                .iter()
                .filter(|s| query.is_empty() || s.title.to_lowercase().contains(&query))
                .cloned()
                .collect();
            let parked: Vec<(String, String)> = app
                .new_session_drafts()
                .into_iter()
                .filter(|(_, label)| query.is_empty() || label.to_lowercase().contains(&query))
                .collect();

            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(sessions_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    egui::ScrollArea::vertical()
                        .id_salt("harness-sessions-scroll")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let row_w = ui.available_width();
                            // Draft "New Session" row.
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(row_w, 32.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let row = Rect::from_min_max(
                                pos2(r.left() + 8.0, r.top() + 1.0),
                                pos2(r.right() - 8.0, r.bottom() - 1.0),
                            );
                            let pp = ui.painter();
                            if draft_selected {
                                pp.rect_filled(row, CornerRadius::same(8), t.row_selected);
                            } else if resp.hovered() {
                                pp.rect_filled(row, CornerRadius::same(8), t.row_hover);
                            }
                            paint_elided(
                                pp,
                                Rect::from_min_max(
                                    pos2(row.left() + 28.0, row.top()),
                                    pos2(row.right() - 26.0, row.bottom()),
                                ),
                                "New Session",
                                font_regular(13.5),
                                t.text,
                                ui.ctx(),
                            );
                            paint_icon(
                                pp,
                                Rect::from_center_size(
                                    pos2(row.right() - 15.0, row.center().y),
                                    vec2(14.0, 14.0),
                                ),
                                Icon::Ellipsis,
                                t.text3,
                                1.3,
                            );
                            if resp.clicked() {
                                act_new_session = true;
                            }

                            // Conversations typed but never sent.
                            for (id, label) in &parked {
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(row_w, 32.0), Sense::click());
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                let row = Rect::from_min_max(
                                    pos2(r.left() + 8.0, r.top() + 1.0),
                                    pos2(r.right() - 8.0, r.bottom() - 1.0),
                                );
                                let pp = ui.painter();
                                if resp.hovered() {
                                    pp.rect_filled(row, CornerRadius::same(8), t.row_hover);
                                }
                                paint_elided(
                                    pp,
                                    Rect::from_min_max(
                                        pos2(row.left() + 28.0, row.top()),
                                        pos2(row.right() - 26.0, row.bottom()),
                                    ),
                                    label,
                                    font_regular(13.5),
                                    t.text2,
                                    ui.ctx(),
                                );
                                if resp.clicked() {
                                    open_draft = Some(id.clone());
                                }
                            }

                            for s in &sessions {
                                let selected = app.session_id == s.id;
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(row_w, 32.0), Sense::click());
                                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                let row = Rect::from_min_max(
                                    pos2(r.left() + 8.0, r.top() + 1.0),
                                    pos2(r.right() - 8.0, r.bottom() - 1.0),
                                );
                                let pp = ui.painter();
                                if selected {
                                    pp.rect_filled(row, CornerRadius::same(8), t.row_selected);
                                } else if resp.hovered() {
                                    pp.rect_filled(row, CornerRadius::same(8), t.row_hover);
                                }
                                paint_elided(
                                    pp,
                                    Rect::from_min_max(
                                        pos2(row.left() + 28.0, row.top()),
                                        pos2(row.right() - 26.0, row.bottom()),
                                    ),
                                    &s.title,
                                    font_regular(13.5),
                                    t.text,
                                    ui.ctx(),
                                );
                                paint_icon(
                                    pp,
                                    Rect::from_center_size(
                                        pos2(row.right() - 15.0, row.center().y),
                                        vec2(14.0, 14.0),
                                    ),
                                    Icon::Ellipsis,
                                    if selected || resp.hovered() {
                                        t.text2
                                    } else {
                                        t.text3
                                    },
                                    1.3,
                                );
                                if resp.clicked() {
                                    open_session = Some(s.id.clone());
                                }
                            }
                            ui.add_space(8.0);
                        });
                },
            );

            // ---- Bottom More button -------------------------------------------
            let more_rect = Rect::from_min_size(
                pos2(full.left() + 8.0, full.bottom() - 42.0),
                vec2(SIDEBAR_W - 16.0, 34.0),
            );
            let mresp = row_response(ui, Id::new("harness-bottom-more"), more_rect);
            if app.popover == Popover::More {
                p.rect_filled(more_rect, CornerRadius::same(10), t.row_selected);
            } else if mresp.hovered() {
                p.rect_filled(more_rect, CornerRadius::same(10), t.row_hover);
            }
            paint_icon(
                &p,
                Rect::from_center_size(
                    pos2(more_rect.left() + 20.0, more_rect.center().y),
                    vec2(16.0, 16.0),
                ),
                Icon::Ellipsis,
                t.text,
                1.5,
            );
            p.text(
                pos2(more_rect.left() + 38.0, more_rect.center().y),
                Align2::LEFT_CENTER,
                "More",
                font_regular(13.5),
                t.text,
            );
            if mresp.clicked() {
                toggle_more = !(app.popover == Popover::More);
            }
        });

    if toggle_sidebar {
        app.sidebar_open = false;
    }
    if toggle_search {
        app.sidebar_search_open = !app.sidebar_search_open;
        if !app.sidebar_search_open {
            app.sidebar_search.clear();
        }
    }
    if let Some(id) = clicked_app {
        app.selected_sidebar_app = Some(id);
        app.tab = Tab::SidebarApp;
        app.settings_open = false;
        app.popover = Popover::None;
    }
    if act_new_session {
        app.new_session();
    }
    if let Some(id) = open_session {
        app.open_session(&id);
    }
    if let Some(id) = open_draft {
        app.open_new_draft(&id);
    }
    if toggle_more {
        app.popover = if app.popover == Popover::More {
            Popover::None
        } else {
            Popover::More
        };
    }
    if let Some((pop, rect)) = open_popover {
        app.popover = pop;
        app.popover_anchor = rect;
    }
    if let Some(tab) = clicked_nav {
        app.tab = tab;
        app.popover = Popover::None;
        app.settings_open = false;
    }
}

/// All floating popovers (More menu, model picker, permission mode,
/// workspace menu, add-plugin dialog, new-task dialog).
pub fn popovers(app: &mut IdeApp, ctx: &egui::Context, t: &Theme) {
    if app.popover == Popover::None {
        return;
    }
    let screen = ctx.screen_rect();
    let backdrop_clicked = popover_backdrop(ctx, "harness-pop");
    let pop = app.popover;
    let mut close = backdrop_clicked;

    match pop {
        Popover::None => {}
        Popover::More => {
            let pos = pos2(10.0, screen.bottom() - 50.0);
            let mut action: Option<&'static str> = None;
            egui::Area::new(Id::new("harness-more-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_BOTTOM)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(186.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if menu_row(ui, t, Icon::Gear, "Settings", "").clicked() {
                            action = Some("settings");
                        }
                        if menu_row(
                            ui,
                            t,
                            Icon::Sparkle,
                            "Tools",
                            &format!("{}", app.runtime.registry.len()),
                        )
                        .clicked()
                        {
                            action = Some("tools");
                        }
                        if menu_row(
                            ui,
                            t,
                            Icon::Book,
                            "Skills",
                            &format!("{}", app.runtime.skills.summaries().len()),
                        )
                        .clicked()
                        {
                            action = Some("skills");
                        }
                        if menu_row(
                            ui,
                            t,
                            Icon::Puzzle,
                            "Connectors",
                            &format!("{}", app.runtime.connectors.list().len()),
                        )
                        .clicked()
                        {
                            action = Some("connectors");
                        }
                        if menu_row(ui, t, Icon::Layers, "Subagents", "").clicked() {
                            action = Some("agent");
                        }
                        if menu_row(ui, t, Icon::Code, "Code review", "").clicked() {
                            action = Some("plans");
                        }
                        if menu_row(
                            ui,
                            t,
                            Icon::Refresh,
                            if app.chat_busy {
                                "Compacting context..."
                            } else {
                                "Compact context"
                            },
                            "",
                        )
                        .clicked()
                        {
                            action = Some("compact");
                        }
                    });
                });
            if let Some(a) = action {
                close = true;
                match a {
                    "settings" => {
                        app.settings_open = true;
                        app.settings_tab = SettingsTab::General;
                    }
                    "tools" => app.tab = Tab::Tools,
                    "connectors" => {
                        app.tab = Tab::Plugins;
                        app.plugins_tab = PluginsTab::Connectors;
                    }
                    "skills" => app.tab = Tab::Skills,
                    "agent" => app.tab = Tab::Agent,
                    "plans" => app.tab = Tab::Plans,
                    "compact" => app.compact_chat(ctx),
                    _ => {}
                }
            }
        }
        Popover::Model => {
            let pos = pos2(app.popover_anchor.left(), app.popover_anchor.top() - 6.0);
            let mut chosen: Option<String> = None;
            let mut refresh = false;
            let mut manage_models = false;
            let all_models = app.models.clone();
            let roster = app.model_roster.clone();
            let current = app.chat_model.clone();
            let mut models: Vec<String> = if roster.is_empty() {
                all_models
            } else {
                all_models
                    .into_iter()
                    .filter(|m| roster.iter().any(|r| r == m) || m == &current)
                    .collect()
            };
            if !models.iter().any(|m| m == &current) {
                models.insert(0, current.clone());
            }
            let loading = app.models_loading;
            egui::Area::new(Id::new("harness-model-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_BOTTOM)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(250.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!("Model · roster {}", models.len()))
                                .font(font_regular(11.5))
                                .color(t.text3),
                        );
                        ui.add_space(2.0);
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .id_salt("harness-model-list")
                            .show(ui, |ui| {
                                for m in &models {
                                    let selected = m == &current;
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(ui.available_width().max(238.0), 32.0),
                                        Sense::click(),
                                    );
                                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                    let p = ui.painter();
                                    if selected {
                                        p.rect_filled(
                                            rect.shrink2(vec2(0.0, 1.0)),
                                            CornerRadius::same(8),
                                            t.row_selected,
                                        );
                                    } else if resp.hovered() {
                                        p.rect_filled(
                                            rect.shrink2(vec2(0.0, 1.0)),
                                            CornerRadius::same(8),
                                            t.row_hover,
                                        );
                                    }
                                    paint_elided(
                                        p,
                                        Rect::from_min_max(
                                            pos2(rect.left() + 10.0, rect.top()),
                                            pos2(rect.right() - 28.0, rect.bottom()),
                                        ),
                                        m,
                                        font_regular(13.0),
                                        t.text,
                                        ui.ctx(),
                                    );
                                    if selected {
                                        paint_icon(
                                            p,
                                            Rect::from_center_size(
                                                pos2(rect.right() - 15.0, rect.center().y),
                                                vec2(14.0, 14.0),
                                            ),
                                            Icon::Check,
                                            t.accent,
                                            1.6,
                                        );
                                    }
                                    if resp.clicked() && !selected {
                                        chosen = Some(m.clone());
                                    }
                                }
                            });
                        ui.add_space(4.0);
                        hairline(ui, t);
                        ui.add_space(4.0);
                        if menu_row(
                            ui,
                            t,
                            Icon::Refresh,
                            if loading {
                                "Loading models..."
                            } else {
                                "Refresh models"
                            },
                            "",
                        )
                        .clicked()
                        {
                            refresh = true;
                        }
                        if menu_row(ui, t, Icon::Sliders, "Manage models & roster...", "").clicked()
                        {
                            manage_models = true;
                        }
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(format!("Provider: {}", app.chat_provider))
                                .font(font_regular(11.5))
                                .color(t.text3),
                        );
                        ui.add_space(4.0);
                    });
                });
            if let Some(m) = chosen {
                app.set_chat_model(m);
                close = true;
            }
            if manage_models {
                app.settings_open = true;
                app.settings_tab = SettingsTab::Models;
                close = true;
            }
            if refresh {
                app.refresh_models(ctx);
            }
        }
        Popover::Permission => {
            let pos = pos2(app.popover_anchor.left(), app.popover_anchor.top() - 6.0);
            let mut chosen: Option<&'static str> = None;
            egui::Area::new(Id::new("harness-perm-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_BOTTOM)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(230.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let effective_label = app.effective_permission_label();
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!("Effective access: {effective_label}"))
                                .font(font_medium(12.5))
                                .color(t.text),
                        );
                        ui.label(
                            egui::RichText::new(app.permission_explanation())
                                .font(font_regular(11.0))
                                .color(t.text3),
                        );
                        ui.add_space(4.0);
                        for opt in ["Workspace Write", "Read Only", "Ask Every Time"] {
                            // Check reflects the shared effective policy, not a
                            // saved preference that Plan/Read Only overrides.
                            let selected = app.effective_permission_label() == opt;
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width().max(218.0), 32.0),
                                Sense::click(),
                            );
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            if resp.hovered() {
                                p.rect_filled(
                                    rect.shrink2(vec2(0.0, 1.0)),
                                    CornerRadius::same(8),
                                    t.row_hover,
                                );
                            }
                            p.text(
                                pos2(rect.left() + 10.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                opt,
                                font_regular(13.0),
                                t.text,
                            );
                            if selected {
                                paint_icon(
                                    p,
                                    Rect::from_center_size(
                                        pos2(rect.right() - 16.0, rect.center().y),
                                        vec2(14.0, 14.0),
                                    ),
                                    Icon::Check,
                                    t.accent,
                                    1.6,
                                );
                            }
                            if resp.clicked() {
                                chosen = Some(match opt {
                                    "Read Only" => "Read Only",
                                    "Ask Every Time" => "Ask Every Time",
                                    _ => "Workspace Write",
                                });
                            }
                        }
                    });
                });
            if let Some(c) = chosen {
                app.permission = c.to_string();
                app.startup_restricted_override = None;
                app.sync_registry_permission();
                app.save_prefs();
                close = true;
            }
        }
        Popover::Mode => {
            let pos = pos2(app.popover_anchor.left(), app.popover_anchor.top() - 6.0);
            let mut chosen: Option<&'static str> = None;
            egui::Area::new(Id::new("harness-mode-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_BOTTOM)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(210.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (opt, hint) in [
                            ("Standard mode", "Normal chat with full tool access"),
                            ("Plan mode", "Plan before making changes"),
                        ] {
                            let selected = app.mode == opt;
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width().max(198.0), 40.0),
                                Sense::click(),
                            );
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            if resp.hovered() {
                                p.rect_filled(
                                    rect.shrink2(vec2(0.0, 1.0)),
                                    CornerRadius::same(8),
                                    t.row_hover,
                                );
                            }
                            p.text(
                                pos2(rect.left() + 10.0, rect.top() + 12.0),
                                Align2::LEFT_CENTER,
                                opt,
                                font_regular(13.0),
                                t.text,
                            );
                            p.text(
                                pos2(rect.left() + 10.0, rect.top() + 28.0),
                                Align2::LEFT_CENTER,
                                hint,
                                font_regular(11.0),
                                t.text3,
                            );
                            if selected {
                                paint_icon(
                                    p,
                                    Rect::from_center_size(
                                        pos2(rect.right() - 16.0, rect.center().y),
                                        vec2(14.0, 14.0),
                                    ),
                                    Icon::Check,
                                    t.accent,
                                    1.6,
                                );
                            }
                            if resp.clicked() {
                                chosen = Some(opt);
                            }
                        }
                    });
                });
            if let Some(opt) = chosen {
                app.mode = opt.to_string();
                app.runtime.task_state.set_plan_mode(opt == "Plan mode");
                app.sync_registry_permission();
                app.status = format!("Switched to {}", app.mode);
                close = true;
            }
        }
        Popover::Workspace => {
            let pos = pos2(app.popover_anchor.left(), app.popover_anchor.bottom() + 4.0);
            let mut new_sess = false;
            let path = app.runtime.workspace_root.display().to_string();
            let tools = app.runtime.registry.len();
            egui::Area::new(Id::new("harness-ws-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_TOP)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(300.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new("Default workspace")
                                .font(font_bold(13.0))
                                .color(t.text),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(&path)
                                .font(font_regular(11.5))
                                .color(t.text3),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(format!("{} MCP tools registered", tools))
                                .font(font_regular(11.5))
                                .color(t.text3),
                        );
                        ui.add_space(6.0);
                        hairline(ui, t);
                        ui.add_space(4.0);
                        if menu_row(ui, t, Icon::PlusCircle, "New session", "").clicked() {
                            new_sess = true;
                        }
                        if menu_row(ui, t, Icon::Plugins, "Plugins", "").clicked() {
                            app.tab = Tab::Plugins;
                            close = true;
                        }
                        if menu_row(ui, t, Icon::Gear, "Settings", "").clicked() {
                            app.settings_open = true;
                            app.settings_tab = SettingsTab::General;
                            close = true;
                        }
                        ui.add_space(4.0);
                    });
                });
            if new_sess {
                app.new_session();
                close = true;
            }
        }
        Popover::PluginAdd => {
            let pos = app.popover_anchor.left_bottom() + vec2(0.0, 6.0);
            let mut install = false;
            egui::Area::new(Id::new("harness-plugin-add-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_TOP)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(380.0);
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("Add plugin").font(font_bold(13.5)).color(t.text));
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new("Install a local plugin bundle (folder containing plugin.json) or a git URL.")
                                .font(font_regular(12.0))
                                .color(t.text3),
                        );
                        ui.add_space(8.0);
                        text_field(ui, t, &mut app.plugin_path_input, "/path/to/plugin or https://…/plugin.git", 356.0);
                        if !app.plugin_error.is_empty() {
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new(&app.plugin_error).font(font_regular(12.0)).color(t.danger));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if button(ui, t, "Install plugin", Some(Icon::Plus), true).clicked() {
                                install = true;
                            }
                            if button(ui, t, "Cancel", None, false).clicked() {
                                close = true;
                            }
                        });
                        ui.add_space(4.0);
                    });
                });
            if install {
                let target = app.plugin_path_input.trim().to_string();
                if target.is_empty() {
                    app.plugin_error = "Enter a plugin directory path or git URL".into();
                } else {
                    match app.runtime.plugins.install_bundle(&target, true) {
                        Ok(v) => {
                            app.runtime
                                .plugins
                                .apply(&app.runtime.registry, &app.runtime.skills);
                            app.tool_names = app
                                .runtime
                                .registry
                                .descriptors()
                                .into_iter()
                                .map(|d| d.name)
                                .collect();
                            app.refresh_models(ctx);
                            app.plugin_path_input.clear();
                            app.plugin_error.clear();
                            app.status = format!(
                                "Installed plugin {} ({})",
                                v.get("bundle").and_then(|x| x.as_str()).unwrap_or("plugin"),
                                v.get("version").and_then(|x| x.as_str()).unwrap_or("?")
                            );
                            close = true;
                        }
                        Err(e) => app.plugin_error = format!("{e:#}"),
                    }
                }
            }
        }
        Popover::TaskNew => {
            let pos = pos2(
                app.popover_anchor
                    .left()
                    .min(screen.width() - 470.0)
                    .max(10.0),
                app.popover_anchor
                    .left_bottom()
                    .y
                    .min(screen.height() - 520.0)
                    .max(10.0)
                    + 6.0,
            );
            let mut create = false;
            egui::Area::new(Id::new("harness-task-new-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .pivot(Align2::LEFT_TOP)
                .show(ctx, |ui| {
                    popup_frame(t).show(ui, |ui| {
                        ui.set_min_width(430.0);
                        ui.set_max_width(430.0);
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("New automation workflow").font(font_bold(13.5)).color(t.text));
                        ui.label(
                            egui::RichText::new("Runs as a chat prompt on your schedule (new chat, this chat, or a new chat each run).")
                                .font(font_regular(11.5))
                                .color(t.text3),
                        );
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Title").font(font_regular(12.0)).color(t.text2));
                        ui.add_space(2.0);
                        text_field(ui, t, &mut app.task_title, "Morning briefing", 400.0);
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("Prompt (with all workflow details)").font(font_regular(12.0)).color(t.text2));
                        ui.add_space(2.0);
                        egui::Frame::new()
                            .fill(t.input_bg)
                            .stroke(Stroke::new(1.0, t.border_strong))
                            .corner_radius(10)
                            .inner_margin(Margin::same(9))
                            .show(ui, |ui| {
                                ui.set_width(398.0);
                                ui.add(
                                    egui::TextEdit::multiline(&mut app.task_prompt)
                                        .frame(false)
                                        .font(font_regular(12.5))
                                        .text_color(t.text)
                                        .hint_text(
                                            egui::RichText::new("Summarize open TODOs and priorities in this workspace, including files and owners")
                                                .font(font_regular(12.5))
                                                .color(t.text3),
                                        )
                                        .desired_width(382.0)
                                        .desired_rows(3)
                                        .margin(Margin::ZERO),
                                );
                            });
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Schedule").font(font_regular(12.0)).color(t.text2));
                        ui.add_space(2.0);
                        let freq_idx = match app.task_freq.as_str() {
                            "daily" => 1,
                            "weekly" => 2,
                            _ => 0,
                        };
                        if let Some(sel) = segmented(ui, t, &["Every N min", "Daily", "Weekly"], freq_idx) {
                            app.task_freq = ["minutes", "daily", "weekly"][sel].to_string();
                        }
                        ui.add_space(5.0);
                        match app.task_freq.as_str() {
                            "daily" => {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("Time (UTC, HH:MM)").font(font_regular(12.0)).color(t.text2));
                                    ui.add_space(4.0);
                                    text_field(ui, t, &mut app.task_time, "09:00", 100.0);
                                });
                            }
                            "weekly" => {
                                ui.label(egui::RichText::new("Day(s) of week").font(font_regular(12.0)).color(t.text2));
                                ui.add_space(2.0);
                                let days = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
                                let current = app.task_weekday.clone();
                                let mut selected_days: Vec<String> = current
                                    .split(',')
                                    .map(|d| d.trim().to_uppercase())
                                    .filter(|d| days.contains(&d.as_str()))
                                    .collect();
                                if selected_days.is_empty() {
                                    selected_days.push("MO".into());
                                }
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                                    for day in days {
                                        let on = selected_days.iter().any(|d| d == day);
                                        if let Some(new_sel) = clickable_pill(ui, t, day, on) {
                                            if new_sel {
                                                if !selected_days.iter().any(|d| d == day) {
                                                    selected_days.push(day.to_string());
                                                }
                                            } else {
                                                selected_days.retain(|d| d != day);
                                            }
                                            if selected_days.is_empty() {
                                                selected_days.push("MO".into());
                                            }
                                            let ordered: Vec<String> = days
                                                .iter()
                                                .filter(|d| selected_days.iter().any(|s| s == *d))
                                                .map(|d| d.to_string())
                                                .collect();
                                            app.task_weekday = ordered.join(",");
                                        }
                                    }
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("Time (UTC, HH:MM)").font(font_regular(12.0)).color(t.text2));
                                    ui.add_space(4.0);
                                    text_field(ui, t, &mut app.task_time, "09:00", 100.0);
                                });
                            }
                            _ => {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("Run every N minutes").font(font_regular(12.0)).color(t.text2));
                                    ui.add_space(4.0);
                                    text_field(ui, t, &mut app.task_every_mins, "60", 100.0);
                                });
                            }
                        }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Deliver to").font(font_regular(12.0)).color(t.text2));
                        ui.add_space(2.0);
                        let target_idx = match app.task_target.as_str() {
                            "this_session" => 1,
                            "new" => 2,
                            _ => 0,
                        };
                        if let Some(sel) = segmented(ui, t, &["New chat", "This chat", "Every run"], target_idx) {
                            app.task_target = ["new_once", "this_session", "new"][sel].to_string();
                        }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Model (optional — blank uses the active model)").font(font_regular(12.0)).color(t.text2));
                        ui.add_space(2.0);
                        text_field(ui, t, &mut app.task_model, "qwen3.5:4b", 220.0);
                        if !app.task_error.is_empty() {
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(&app.task_error).font(font_regular(12.0)).color(t.danger));
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if button(ui, t, "Create workflow", Some(Icon::Plus), true).clicked() {
                                create = true;
                            }
                            if button(ui, t, "Cancel", Some(Icon::X), false).clicked() {
                                close = true;
                            }
                        });
                        ui.add_space(4.0);
                    });
                });
            if create {
                let title = app.task_title.trim().to_string();
                let prompt = app.task_prompt.trim().to_string();
                let model = app.task_model.trim().to_string();
                if title.is_empty() || prompt.is_empty() {
                    app.task_error = "Title and prompt are required".into();
                } else {
                    let schedule_res: std::result::Result<
                        crate::scheduled_tasks::Schedule,
                        String,
                    > = match app.task_freq.as_str() {
                        "daily" => match parse_hhmm(&app.task_time) {
                            Some((h, m)) => Ok(crate::scheduled_tasks::Schedule::Daily {
                                at: format!("{h:02}:{m:02}"),
                            }),
                            None => Err("Daily time must be HH:MM (UTC), e.g. 09:00".into()),
                        },
                        "weekly" => {
                            if app.task_weekday.trim().is_empty() {
                                Err("Select at least one weekday".into())
                            } else if parse_hhmm(&app.task_time).is_none() {
                                Err("Weekly time must be HH:MM (UTC), e.g. 09:00".into())
                            } else {
                                Ok(crate::scheduled_tasks::Schedule::Rrule {
                                    expr: weekly_rrule(&app.task_weekday, &app.task_time),
                                })
                            }
                        }
                        _ => match app.task_every_mins.trim().parse::<u64>() {
                            Ok(mins) if mins > 0 => {
                                Ok(crate::scheduled_tasks::Schedule::Every { secs: mins * 60 })
                            }
                            _ => Err("Interval must be at least 1 minute".into()),
                        },
                    };
                    match schedule_res {
                        Err(msg) => app.task_error = msg,
                        Ok(schedule) => {
                            let now = chrono::Utc::now();
                            let task = crate::scheduled_tasks::ScheduledTask {
                                id: String::new(),
                                name: title.clone(),
                                schedule,
                                action: crate::scheduled_tasks::TaskAction::Agent {
                                    prompt: prompt.clone(),
                                    agent: None,
                                    model: if model.is_empty() { None } else { Some(model) },
                                },
                                enabled: true,
                                created_at: now,
                                last_run: None,
                                next_run: None,
                                last_ok: None,
                                last_output: None,
                                run_count: 0,
                                target: Some(app.task_target.clone()),
                                session_id: None,
                                updated_at: None,
                            };
                            match app.runtime.scheduler.create(task) {
                                Ok(t) => {
                                    app.tasks = app.runtime.scheduler.list();
                                    app.task_title.clear();
                                    app.task_prompt.clear();
                                    app.task_model.clear();
                                    app.task_error.clear();
                                    app.status = format!("Created automation workflow {}", t.name);
                                    close = true;
                                }
                                Err(e) => app.task_error = format!("{e:#}"),
                            }
                        }
                    }
                }
            }
        }
    }

    if close {
        app.popover = Popover::None;
    }
}

/// Small helper so other modules can render an Arc<LayoutJob> label style.
#[allow(dead_code)]
pub fn job_label(job: LayoutJob) -> egui::Label {
    egui::Label::new(job)
}

#[allow(dead_code)]
fn _keep_imports(_: Arc<str>, _: Pos2) {}
