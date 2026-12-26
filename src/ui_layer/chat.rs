//! Chat surface: "Into the Unknown" hero composer, Harness conversation view
//! with Environment card, trajectory tab, todo/goal strip, status line and
//! the ask_user_question modal.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
};
use egui::epaint::Shape;
use egui::text::LayoutJob;
use egui::text_selection::LabelSelectionState;

use super::theme::*;
use super::widgets::*;
use super::*;

const HERO_CARD_H: f32 = 124.0;
const CHAT_CARD_H: f32 = 104.0;

pub fn chat_page(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.bg);
    if app.chat_entries.is_empty() {
        hero_view(app, ui, ctx, t, full);
    } else {
        conversation_view(app, ui, ctx, t, full);
    }
}

// ---------------------------------------------------------------------------
// Hero (New Session)
// ---------------------------------------------------------------------------

fn hero_view(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme, full: Rect) {
    let p = ui.painter().clone();

    // Top-right sidebar/panel toggle, matching the desktop window chrome.
    let panel_rect = Rect::from_center_size(
        pos2(full.right() - 30.0, full.top() + 28.0),
        vec2(30.0, 30.0),
    );
    let panel_resp = ui
        .interact(panel_rect, Id::new("harness-hero-panel"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if panel_resp.hovered() {
        p.rect_filled(panel_rect, CornerRadius::same(8), t.row_hover);
    }
    paint_icon(
        &p,
        Rect::from_center_size(panel_rect.center(), vec2(17.0, 17.0)),
        Icon::Sidebar,
        t.text2,
        1.5,
    );
    if panel_resp.clicked() {
        app.sidebar_open = false;
    }

    let stack_w = (full.width() - 48.0).min(832.0);
    let stack_left = full.center().x - stack_w / 2.0;
    let stack_top = ((full.height() - 212.0) / 2.0 - 8.0).max(24.0);

    // ---- Headline: Ann logo + "Into the Unknown" + Preview pill -------------
    let title_font = font_medium(26.0);
    let tg =
        ctx.fonts(|f| f.layout_no_wrap("Into the Unknown".to_owned(), title_font.clone(), t.text));
    let pill_font = font_bold(10.5);
    let pg =
        ctx.fonts(|f| f.layout_no_wrap("Preview".to_owned(), pill_font.clone(), t.hero_pill_fg));
    let pill_size = pg.size() + vec2(14.0, 7.0);
    let head_cy = stack_top + 20.0;
    let content_w = 40.0 + 10.0 + tg.size().x + 8.0 + pill_size.x;
    let start_x = full.center().x - content_w / 2.0;
    let wrect = Rect::from_min_size(pos2(start_x, head_cy - 20.0), vec2(40.0, 40.0));
    paint_ann_logo(&p, wrect, t.text, ANN_ORANGE, t.bg);
    let title_x = start_x + 40.0 + 10.0;
    p.galley(
        pos2(title_x, head_cy - tg.size().y / 2.0),
        tg.clone(),
        t.text,
    );
    let pill_rect =
        Rect::from_min_size(pos2(title_x + tg.size().x + 8.0, head_cy - 15.0), pill_size);
    p.rect_filled(pill_rect, CornerRadius::same(7), t.hero_pill_bg);
    p.galley(pill_rect.min + vec2(7.0, 3.5), pg, t.hero_pill_fg);

    // ---- Selector row: workspace + mode -------------------------------------
    let sel_top = stack_top + 52.0;
    let sel_cy = sel_top + 12.0;
    let mut x = stack_left + 6.0;

    let ws_label = "Default workspace";
    let ws_text_w = measure(ui, ws_label, font_regular(13.0));
    let ws_rect = Rect::from_min_size(
        pos2(x, sel_top),
        vec2(16.0 + 6.0 + ws_text_w + 4.0 + 12.0, 24.0),
    );
    let ws_resp = ui
        .interact(ws_rect, Id::new("harness-hero-ws"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if ws_resp.hovered() {
        p.rect_filled(
            ws_rect.expand2(vec2(4.0, 2.0)),
            CornerRadius::same(8),
            t.row_hover,
        );
    }
    paint_icon(
        &p,
        Rect::from_center_size(pos2(ws_rect.left() + 8.0, sel_cy), vec2(16.0, 16.0)),
        Icon::Folder,
        t.text2,
        1.5,
    );
    p.text(
        pos2(ws_rect.left() + 22.0, sel_cy),
        Align2::LEFT_CENTER,
        ws_label,
        font_regular(13.0),
        t.text2,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(ws_rect.right() - 6.0, sel_cy), vec2(12.0, 12.0)),
        Icon::ChevronDown,
        t.text3,
        1.4,
    );
    if ws_resp.clicked() {
        app.popover = if app.popover == Popover::Workspace {
            Popover::None
        } else {
            Popover::Workspace
        };
        app.popover_anchor = ws_rect;
    }
    x += ws_rect.width() + 22.0;

    let mode_label = app.mode.clone();
    let mode_text_w = measure(ui, &mode_label, font_regular(13.0));
    let mode_rect = Rect::from_min_size(
        pos2(x, sel_top),
        vec2(16.0 + 6.0 + mode_text_w + 4.0 + 12.0, 24.0),
    );
    let mode_resp = ui
        .interact(mode_rect, Id::new("harness-hero-mode"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if mode_resp.hovered() {
        p.rect_filled(
            mode_rect.expand2(vec2(4.0, 2.0)),
            CornerRadius::same(8),
            t.row_hover,
        );
    }
    paint_icon(
        &p,
        Rect::from_center_size(pos2(mode_rect.left() + 8.0, sel_cy), vec2(16.0, 16.0)),
        Icon::Sparkle,
        t.text2,
        1.4,
    );
    p.text(
        pos2(mode_rect.left() + 22.0, sel_cy),
        Align2::LEFT_CENTER,
        &mode_label,
        font_regular(13.0),
        t.text2,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(mode_rect.right() - 6.0, sel_cy), vec2(12.0, 12.0)),
        Icon::ChevronDown,
        t.text3,
        1.4,
    );
    if mode_resp.clicked() {
        app.popover = if app.popover == Popover::Mode {
            Popover::None
        } else {
            Popover::Mode
        };
        app.popover_anchor = mode_rect;
    }

    // ---- Composer card -------------------------------------------------------
    let card = Rect::from_min_size(
        pos2(stack_left, stack_top + 88.0),
        vec2(stack_w, HERO_CARD_H),
    );
    draw_composer(
        app,
        ui,
        ctx,
        t,
        card,
        2,
        "Describe what you want to build, / commands, @ files or sessions",
    );
}

// ---------------------------------------------------------------------------
// Composer card (shared by hero and conversation views)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn draw_composer(
    app: &mut IdeApp,
    ui: &mut Ui,
    ctx: &egui::Context,
    t: &Theme,
    card: Rect,
    rows: usize,
    hint: &str,
) {
    // Slash-command palette navigation happens before the TextEdit so arrow
    // keys move the palette selection instead of the text cursor, and Enter
    // executes the selected command instead of inserting a newline.
    let mut slash_accept = false;
    let mut slash_enter = false;
    if app.chat_input.trim().is_empty() && !app.slash_suppressed.is_empty() {
        app.slash_suppressed.clear();
    }
    let pre_palette = super::slash_commands::palette(app, &app.chat_input);
    let pre_palette_active =
        !pre_palette.is_empty() && app.slash_suppressed != app.chat_input.trim().to_string();
    if pre_palette_active {
        let (up, down, tab, esc, enter_key) = ctx.input_mut(|i| {
            let shift = i.modifiers.shift;
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                if shift {
                    false
                } else {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                },
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                if shift {
                    false
                } else {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                },
            )
        });
        let len = pre_palette.len();
        if up {
            app.slash_selected = if app.slash_selected == 0 {
                len.saturating_sub(1)
            } else {
                app.slash_selected - 1
            };
        }
        if down {
            app.slash_selected = (app.slash_selected + 1) % len;
        }
        if tab {
            slash_accept = true;
        }
        if esc {
            app.slash_suppressed = app.chat_input.trim().to_string();
        }
        if enter_key {
            slash_enter = true;
        }
    }

    let p = ui.painter().clone();
    let radius = CornerRadius::same(20);
    // Soft outer glow, subtle in light mode like the composer card.
    if !t.dark {
        for (expand, alpha) in [(1.0f32, 12u8), (3.0, 7u8)] {
            p.rect_stroke(
                card.expand(expand),
                CornerRadius::same(20 + expand.round() as u8),
                Stroke::new(1.5, Color32::from_rgba_unmultiplied(0, 0, 0, alpha)),
                StrokeKind::Outside,
            );
        }
    }
    p.rect_filled(card, radius, t.composer);
    p.rect_stroke(
        card,
        radius,
        Stroke::new(1.0, t.composer_border),
        StrokeKind::Inside,
    );

    // Input text area.
    let text_rect = Rect::from_min_max(
        pos2(card.left() + 18.0, card.top() + 14.0),
        pos2(card.right() - 18.0, card.bottom() - 48.0),
    );
    let hint_text = RichText::new(hint).font(font_regular(15.0)).color(t.text3);
    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.add(
                    TextEdit::multiline(&mut app.chat_input)
                        .id_salt(("composer", app.composer_epoch))
                        .frame(false)
                        .margin(Margin::ZERO)
                        .font(font_regular(15.0))
                        .text_color(t.text)
                        .hint_text(hint_text)
                        .desired_width(text_rect.width())
                        .desired_rows(rows),
                )
            },
        )
        .inner;
    // Clicking empty space inside the composer card (not only the exact text
    // rows) must focus the input so typing works from anywhere in the card.
    let focus_rect = Rect::from_min_max(
        pos2(card.left() + 8.0, card.top() + 6.0),
        pos2(card.right() - 8.0, card.bottom() - 46.0),
    );
    let focus_resp = ui.interact(
        focus_rect,
        Id::new(("harness-composer-focus", (card.top() * 10.0) as i32)),
        Sense::click(),
    );
    if focus_resp.clicked() && !edit_resp.has_focus() {
        edit_resp.request_focus();
    }
    let enter = edit_resp.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
    let palette_entries = super::slash_commands::palette(app, &app.chat_input);
    let palette_active =
        !palette_entries.is_empty() && app.slash_suppressed != app.chat_input.trim().to_string();
    if palette_active && app.slash_selected >= palette_entries.len() {
        app.slash_selected = palette_entries.len().saturating_sub(1);
    }

    let row_cy = card.bottom() - 25.0;
    let id_base = (card.top() * 10.0) as i32;

    // ---- "+" attach button ---------------------------------------------------
    let plus_rect = Rect::from_center_size(pos2(card.left() + 31.0, row_cy), vec2(30.0, 30.0));
    let plus_resp = ui
        .interact(
            plus_rect,
            Id::new(("harness-plus", id_base)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    let plus_bg = if t.dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 30)
    } else {
        Color32::from_rgb(0xf0, 0xf1, 0xf3)
    };
    let plus_fill = if plus_resp.hovered() {
        blend(plus_bg, t.text, 0.08)
    } else {
        plus_bg
    };
    p.circle_filled(plus_rect.center(), 15.0, plus_fill);
    paint_icon(
        &p,
        Rect::from_center_size(plus_rect.center(), vec2(15.0, 15.0)),
        Icon::Plus,
        t.text,
        1.7,
    );
    if plus_resp.clicked() {
        if !app.chat_input.contains('@') {
            app.chat_input.push_str("@");
        }
        edit_resp.request_focus();
    }

    // ---- Permission selector (always shows the shared effective policy) ------
    let perm_label = app.effective_permission_label().to_string();
    let perm_w = measure(ui, &perm_label, font_regular(13.0));
    let perm_rect = Rect::from_min_size(
        pos2(card.left() + 58.0, row_cy - 12.0),
        vec2(16.0 + 6.0 + perm_w + 4.0 + 12.0, 24.0),
    );
    let perm_resp = ui
        .interact(
            perm_rect,
            Id::new(("harness-perm", id_base)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(app.permission_explanation());
    if perm_resp.hovered() {
        p.rect_filled(
            perm_rect.expand2(vec2(6.0, 2.0)),
            CornerRadius::same(8),
            if t.dark { t.row_hover } else { t.row_hover },
        );
    }
    paint_icon(
        &p,
        Rect::from_center_size(pos2(perm_rect.left() + 8.0, row_cy), vec2(16.0, 16.0)),
        Icon::Globe,
        t.text2,
        1.4,
    );
    p.text(
        pos2(perm_rect.left() + 22.0, row_cy),
        Align2::LEFT_CENTER,
        &perm_label,
        font_regular(13.0),
        t.text2,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(perm_rect.right() - 6.0, row_cy), vec2(12.0, 12.0)),
        Icon::ChevronDown,
        t.text3,
        1.4,
    );
    if perm_resp.clicked() {
        app.popover = if app.popover == Popover::Permission {
            Popover::None
        } else {
            Popover::Permission
        };
        app.popover_anchor = perm_rect;
    }

    // ---- Send button ---------------------------------------------------------
    let send_center = pos2(card.right() - 30.0, row_cy);
    let send_rect = Rect::from_center_size(send_center, vec2(34.0, 34.0));
    let send_resp = ui
        .interact(
            send_rect,
            Id::new(("harness-send", id_base)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(if app.chat_busy {
            "Stop generating"
        } else {
            "Send"
        });
    let active = !app.chat_busy && !app.chat_input.trim().is_empty();
    // Slash commands such as /stop, /status and /help must still run while a
    // turn is busy; send_chat dispatches built-ins before the busy check.
    let enter_active = !app.chat_input.trim().is_empty()
        && (!app.chat_busy || app.chat_input.trim_start().starts_with('/'));
    if app.chat_busy {
        let base = if t.dark {
            Color32::from_rgb(0x38, 0x38, 0x3c)
        } else {
            Color32::from_rgb(0xe9, 0xeb, 0xef)
        };
        p.circle_filled(
            send_center,
            16.0,
            if send_resp.hovered() {
                blend(base, t.danger, 0.25)
            } else {
                base
            },
        );
        // Clear painted stop / cancel square (never a raw white unicode glyph).
        paint_icon(
            &p,
            Rect::from_center_size(send_center, vec2(14.0, 14.0)),
            Icon::Stop,
            if send_resp.hovered() {
                t.danger
            } else {
                t.text
            },
            1.6,
        );
    } else {
        let bg = if active {
            if send_resp.hovered() {
                blend(t.accent, Color32::WHITE, 0.12)
            } else {
                t.accent
            }
        } else if t.dark {
            Color32::from_rgb(0x31, 0x3a, 0x4d)
        } else {
            Color32::from_rgb(0xd6, 0xe1, 0xf9)
        };
        p.circle_filled(send_center, 16.0, bg);
        let arrow_col = if t.dark && !active {
            Color32::from_rgb(0x6c, 0x77, 0x8e)
        } else {
            Color32::WHITE
        };
        paint_icon(
            &p,
            Rect::from_center_size(send_center, vec2(16.0, 16.0)),
            Icon::ArrowUp,
            arrow_col,
            1.9,
        );
    }

    // ---- Model selector -------------------------------------------------------
    let model_text = app.chat_model.clone();
    let mtw = measure(ui, &model_text, font_regular(13.0));
    let model_rect = Rect::from_min_size(
        pos2(send_rect.left() - 12.0 - (mtw + 4.0 + 12.0), row_cy - 12.0),
        vec2(mtw + 4.0 + 12.0, 24.0),
    );
    let model_resp = ui
        .interact(
            model_rect,
            Id::new(("harness-model", id_base)),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if model_resp.hovered() {
        p.rect_filled(
            model_rect.expand2(vec2(6.0, 2.0)),
            CornerRadius::same(8),
            t.row_hover,
        );
    }
    p.text(
        pos2(model_rect.left(), row_cy),
        Align2::LEFT_CENTER,
        &model_text,
        font_regular(13.0),
        t.text2,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(model_rect.right() - 6.0, row_cy), vec2(12.0, 12.0)),
        Icon::ChevronDown,
        t.text3,
        1.4,
    );
    if model_resp.clicked() {
        app.popover = if app.popover == Popover::Model {
            Popover::None
        } else {
            Popover::Model
        };
        app.popover_anchor = model_rect;
    }

    let send_clicked = send_resp.clicked();
    if app.chat_busy && send_clicked {
        app.chat_cancel.store(true, Ordering::SeqCst);
        // Fail closed any approval wait immediately so cancellation cannot leave
        // the worker blocked on a modal and cannot later execute the action.
        app.deny_all_pending_approvals("request cancelled by user");
        app.status = "Stopping after the current step...".into();
    }

    // ---- Slash command palette -------------------------------------------------
    let mut consume_enter = false;
    let mut execute_slash: Option<String> = None;
    if palette_active {
        let selected = app.slash_selected.min(palette_entries.len() - 1);
        let clicked = slash_palette(ctx, t, card, &palette_entries, selected);
        if let Some(idx) = clicked {
            let entry = &palette_entries[idx];
            if entry.fill_only {
                app.chat_input = entry.insert.clone();
                app.slash_selected = 0;
                app.slash_suppressed.clear();
                slash_set_cursor_end(ctx, edit_resp.id, &app.chat_input);
                edit_resp.request_focus();
            } else {
                execute_slash = entry
                    .execute
                    .clone()
                    .or_else(|| Some(format!("/{}", entry.token)));
            }
        } else if slash_accept {
            let entry = &palette_entries[selected];
            app.chat_input = entry.insert.clone();
            app.slash_selected = 0;
            app.slash_suppressed.clear();
            slash_set_cursor_end(ctx, edit_resp.id, &app.chat_input);
            edit_resp.request_focus();
            consume_enter = true;
        } else if slash_enter {
            let entry = &palette_entries[selected];
            if entry.fill_only {
                app.chat_input = entry.insert.clone();
                app.slash_selected = 0;
                app.slash_suppressed.clear();
                slash_set_cursor_end(ctx, edit_resp.id, &app.chat_input);
                edit_resp.request_focus();
            } else {
                execute_slash = entry
                    .execute
                    .clone()
                    .or_else(|| Some(format!("/{}", entry.token)));
            }
            consume_enter = true;
        }
    }
    if let Some(command) = execute_slash {
        app.chat_input = command;
        app.slash_suppressed.clear();
        app.send_chat(ctx);
        return;
    }

    let should_send = (send_clicked && active) || (enter && enter_active && !consume_enter);
    if should_send {
        app.send_chat(ctx);
    }
}

fn slash_set_cursor_end(ctx: &egui::Context, id: Id, text: &str) {
    if let Some(mut state) = TextEdit::load_state(ctx, id) {
        let end = egui::text::CCursor::new(text.chars().count());
        state
            .cursor
            .set_char_range(Some(egui::text_selection::CCursorRange::one(end)));
        TextEdit::store_state(ctx, id, state);
    }
}

/// Draw the floating slash-command/skill/plugin palette above the composer.
/// Returns the clicked row index, if any.
fn slash_palette(
    ctx: &egui::Context,
    t: &Theme,
    card: Rect,
    entries: &[super::slash_commands::SlashEntry],
    selected: usize,
) -> Option<usize> {
    let width = (card.width()).clamp(360.0, 640.0);
    let pos = pos2(card.left(), card.top() - 8.0);
    let mut clicked = None;
    egui::Area::new(Id::new("harness-slash-palette"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(Align2::LEFT_BOTTOM)
        .show(ctx, |ui| {
            popup_frame(t).show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Slash commands · skills · plugins")
                            .font(font_regular(11.5))
                            .color(t.text3),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("↑↓ navigate · Tab/Enter select · Esc close")
                                .font(font_regular(10.5))
                                .color(t.text3),
                        );
                    });
                });
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("harness-slash-palette-list")
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for (i, entry) in entries.iter().enumerate() {
                            let row_w = ui.available_width().max(width - 12.0);
                            let (rect, resp) =
                                ui.allocate_exact_size(vec2(row_w, 44.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            if i == selected {
                                p.rect_filled(
                                    rect.shrink2(vec2(0.0, 1.0)),
                                    CornerRadius::same(9),
                                    t.row_selected,
                                );
                            } else if resp.hovered() {
                                p.rect_filled(
                                    rect.shrink2(vec2(0.0, 1.0)),
                                    CornerRadius::same(9),
                                    t.row_hover,
                                );
                            }
                            let usage = if entry.usage.is_empty() {
                                String::new()
                            } else {
                                format!(" {}", entry.usage)
                            };
                            p.text(
                                pos2(rect.left() + 12.0, rect.top() + 15.0),
                                Align2::LEFT_CENTER,
                                &entry.label,
                                font_mono(13.0),
                                t.text,
                            );
                            let label_w = measure(ui, &entry.label, font_mono(13.0));
                            if !usage.is_empty() {
                                p.text(
                                    pos2(rect.left() + 12.0 + label_w + 2.0, rect.top() + 15.0),
                                    Align2::LEFT_CENTER,
                                    &usage,
                                    font_mono(11.5),
                                    t.text3,
                                );
                            }
                            p.text(
                                pos2(rect.right() - 12.0, rect.top() + 15.0),
                                Align2::RIGHT_CENTER,
                                entry.category,
                                font_regular(10.5),
                                t.text3,
                            );
                            paint_elided(
                                p,
                                Rect::from_min_max(
                                    pos2(rect.left() + 12.0, rect.top() + 23.0),
                                    pos2(rect.right() - 12.0, rect.bottom() - 1.0),
                                ),
                                &entry.description,
                                font_regular(11.5),
                                t.text2,
                                ui.ctx(),
                            );
                            if resp.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
                ui.add_space(4.0);
            });
        });
    clicked
}

// ---------------------------------------------------------------------------
// Conversation view
// ---------------------------------------------------------------------------

fn conversation_view(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme, full: Rect) {
    let p = ui.painter().clone();
    p.rect_filled(full, 0.0, t.bg);

    let show_env = full.width() >= 1150.0 && app.chat_view == ChatView::Chat;

    // ---- Header -------------------------------------------------------------
    let title = app
        .sessions_list
        .iter()
        .find(|s| s.id == app.session_id)
        .map(|s| s.title.clone())
        .or_else(|| {
            app.chat_entries
                .iter()
                .find(|e| e.kind == ChatKind::User)
                .map(|e| truncate(&e.text.replace('\n', " "), 56))
        })
        .unwrap_or_else(|| "New Session".to_string());

    let title_cy = full.top() + 22.0;
    let right_icons_w = 84.0;
    let env_reserve = if show_env { 340.0 } else { 0.0 };
    let title_max = (full.width() - 260.0 - right_icons_w - env_reserve * 0.0).max(120.0);
    let title_w = paint_elided(
        &p,
        Rect::from_min_max(
            pos2(full.left() + 24.0, title_cy - 12.0),
            pos2(full.left() + 24.0 + title_max, title_cy + 12.0),
        ),
        &title,
        font_medium(15.5),
        t.text,
        ctx,
    );
    // Mode selector next to the title.
    let mode_label = app.mode.clone();
    let mode_w = measure(ui, &mode_label, font_regular(13.0));
    let mode_x = full.left() + 24.0 + title_w + 18.0;
    let mode_rect = Rect::from_min_size(
        pos2(mode_x, title_cy - 12.0),
        vec2(16.0 + 6.0 + mode_w + 4.0 + 12.0, 24.0),
    );
    let mode_resp = ui
        .interact(mode_rect, Id::new("harness-chat-mode"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if mode_resp.hovered() {
        p.rect_filled(
            mode_rect.expand2(vec2(5.0, 2.0)),
            CornerRadius::same(8),
            t.row_hover,
        );
    }
    paint_icon(
        &p,
        Rect::from_center_size(pos2(mode_rect.left() + 8.0, title_cy), vec2(15.0, 15.0)),
        Icon::Sparkle,
        t.text2,
        1.35,
    );
    p.text(
        pos2(mode_rect.left() + 22.0, title_cy),
        Align2::LEFT_CENTER,
        &mode_label,
        font_regular(13.0),
        t.text2,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(mode_rect.right() - 6.0, title_cy), vec2(12.0, 12.0)),
        Icon::ChevronDown,
        t.text3,
        1.4,
    );
    if mode_resp.clicked() {
        app.popover = if app.popover == Popover::Mode {
            Popover::None
        } else {
            Popover::Mode
        };
        app.popover_anchor = mode_rect;
    }

    // Right-side header icons.
    let mut toggle_sidebar = false;
    let panel_rect = Rect::from_center_size(pos2(full.right() - 28.0, title_cy), vec2(30.0, 30.0));
    let panel_resp = ui
        .interact(panel_rect, Id::new("harness-chat-panel"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if panel_resp.hovered() {
        p.rect_filled(panel_rect, CornerRadius::same(8), t.row_hover);
    }
    paint_icon(
        &p,
        Rect::from_center_size(panel_rect.center(), vec2(17.0, 17.0)),
        Icon::Sidebar,
        t.text2,
        1.5,
    );
    if panel_resp.clicked() {
        toggle_sidebar = true;
    }
    let dots_rect = Rect::from_center_size(pos2(full.right() - 62.0, title_cy), vec2(30.0, 30.0));
    let dots_resp = ui
        .interact(dots_rect, Id::new("harness-chat-dots"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if dots_resp.hovered() {
        p.rect_filled(dots_rect, CornerRadius::same(8), t.row_hover);
    }
    paint_icon(
        &p,
        Rect::from_center_size(dots_rect.center(), vec2(16.0, 16.0)),
        Icon::Ellipsis,
        t.text2,
        1.4,
    );
    if dots_resp.clicked() {
        app.popover = if app.popover == Popover::More {
            Popover::None
        } else {
            Popover::More
        };
    }
    let list_rect = Rect::from_center_size(pos2(full.right() - 96.0, title_cy), vec2(30.0, 30.0));
    let list_resp = ui
        .interact(list_rect, Id::new("harness-chat-list"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if list_resp.hovered() {
        p.rect_filled(list_rect, CornerRadius::same(8), t.row_hover);
    }
    paint_icon(
        &p,
        Rect::from_center_size(list_rect.center(), vec2(16.0, 16.0)),
        Icon::Layers,
        t.text2,
        1.4,
    );
    if list_resp.clicked() {
        app.chat_view = if app.chat_view == ChatView::Chat {
            ChatView::Trajectory
        } else {
            ChatView::Chat
        };
    }

    // Tabs: Chat / Trajectory / ...
    let tabs_top = full.top() + 44.0;
    let tab_cy = tabs_top + 17.0;
    let hair_y = tabs_top + 34.0;
    let mut clicked_view: Option<ChatView> = None;
    let mut tx = full.left() + 24.0;
    for (label, view) in [
        ("Chat", ChatView::Chat),
        ("Trajectory", ChatView::Trajectory),
    ] {
        let selected = app.chat_view == view;
        let font = if selected {
            font_medium(13.0)
        } else {
            font_regular(13.0)
        };
        let g = ctx.fonts(|f| f.layout_no_wrap(label.to_owned(), font.clone(), t.text));
        let tw = g.size().x;
        let trect = Rect::from_min_size(pos2(tx - 6.0, tabs_top), vec2(tw + 12.0, 34.0));
        let tresp = ui
            .interact(trect, Id::new(("harness-tab", label)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let col = if selected {
            t.accent
        } else if tresp.hovered() {
            t.text
        } else {
            t.text2
        };
        let g = ctx.fonts(|f| f.layout_no_wrap(label.to_owned(), font, col));
        p.galley(pos2(tx, tab_cy - g.size().y / 2.0), g, col);
        if selected {
            let underline = Rect::from_min_size(pos2(tx - 4.0, hair_y - 2.0), vec2(tw + 8.0, 2.0));
            p.rect_filled(underline, CornerRadius::same(1), t.accent);
        }
        if tresp.clicked() && !selected {
            clicked_view = Some(view);
        }
        tx += tw + 28.0;
    }
    // "..." tab menu
    let more_tab = Rect::from_center_size(pos2(tx + 2.0, tab_cy), vec2(26.0, 26.0));
    let more_tab_resp = ui
        .interact(more_tab, Id::new("harness-tab-more"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if more_tab_resp.hovered() {
        p.rect_filled(more_tab, CornerRadius::same(7), t.row_hover);
    }
    paint_icon(
        &p,
        Rect::from_center_size(more_tab.center(), vec2(15.0, 15.0)),
        Icon::Ellipsis,
        t.text2,
        1.4,
    );
    if more_tab_resp.clicked() {
        app.popover = if app.popover == Popover::More {
            Popover::None
        } else {
            Popover::More
        };
    }
    // Hairline under the tabs.
    p.line_segment(
        [pos2(full.left(), hair_y), pos2(full.right(), hair_y)],
        Stroke::new(1.0, t.border),
    );
    if toggle_sidebar {
        app.sidebar_open = false;
    }
    if let Some(v) = clicked_view {
        app.chat_view = v;
    }

    // ---- Bottom composer geometry -------------------------------------------
    let todos = app.runtime.task_state.todos();
    let goal = app.runtime.goals.current();
    let plan_mode = app.runtime.task_state.plan_mode();
    let has_strip = !todos.is_empty() || goal.is_some() || plan_mode;
    let strip_h = if has_strip { 32.0 } else { 0.0 };

    let header_bottom = hair_y + 1.0;
    let right_reserve = if show_env { 344.0 } else { 20.0 };
    let chat_area = Rect::from_min_max(
        pos2(full.left(), header_bottom),
        pos2(full.right() - right_reserve, full.bottom()),
    );
    let card_w = (chat_area.width() - 48.0).max(320.0).min(800.0);
    let card_x = chat_area.center().x - card_w / 2.0;
    let card_bottom = full.bottom() - 30.0;
    let card_top = card_bottom - CHAT_CARD_H;
    let card_rect = Rect::from_min_size(pos2(card_x, card_top), vec2(card_w, CHAT_CARD_H));
    let transcript_rect = Rect::from_min_max(
        pos2(full.left(), header_bottom + 2.0),
        pos2(
            chat_area.right(),
            (card_top - strip_h - 10.0).max(header_bottom + 80.0),
        ),
    );

    // ---- Transcript / trajectory --------------------------------------------
    let busy = app.chat_busy;
    if app.chat_view == ChatView::Trajectory {
        trajectory_view(ui, ctx, t, transcript_rect, &app.chat_entries);
    } else {
        let entries = &mut app.chat_entries;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(transcript_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ScrollArea::vertical()
                    .id_salt("harness-transcript")
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let avail = ui.available_width();
                        let content_w = (avail - 48.0).max(240.0).min(800.0);
                        let pad = ((avail - content_w) / 2.0).max(24.0);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            ui.add_space(pad);
                            ui.vertical(|ui| {
                                ui.set_width(content_w);
                                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                                ui.add_space(16.0);
                                // Copying a selection needs every label in
                                // it, including those scrolled out of view.
                                let all = LabelSelectionState::load(ctx).has_selection();
                                // Entries after the first reply are set with
                                // the line spacing of its text.
                                let mut line_gap = 0.0;
                                for (idx, entry) in entries.iter_mut().enumerate() {
                                    show_entry(ui, t, entry, idx, content_w, busy, all, line_gap);
                                    if entry.kind == ChatKind::Assistant && !entry.text.is_empty() {
                                        line_gap = 5.0;
                                    }
                                }
                                if busy {
                                    ui.horizontal(|ui| {
                                        ui.add_space(2.0);
                                        ui.add(egui::Spinner::new().size(13.0).color(t.text2));
                                        ui.label(
                                            RichText::new("Harness is working…")
                                                .font(font_regular(12.5))
                                                .color(t.text2),
                                        );
                                    });
                                    ui.add_space(6.0);
                                }
                                ui.add_space(14.0);
                            });
                        });
                    });
            },
        );
    }

    // ---- Todo / goal / plan-mode strip above the composer --------------------
    if has_strip {
        let strip_rect =
            Rect::from_min_size(pos2(card_x, card_top - 8.0 - 26.0), vec2(card_w, 26.0));
        draw_task_strip(ui, ctx, t, strip_rect, plan_mode, goal.as_ref(), &todos);
    }

    // ---- Composer ------------------------------------------------------------
    draw_composer(
        app,
        ui,
        ctx,
        t,
        card_rect,
        1,
        "Message or run a task, / commands, @ files or sessions",
    );

    // ---- Status strip --------------------------------------------------------
    // Token totals come from provider-reported usage. Context occupancy is a
    // separate conservative estimate and is never derived from billing totals.
    let occupancy_tokens = match app.occupancy {
        Some((at, tokens)) if at.elapsed().as_millis() < 1_000 => tokens,
        previous => {
            let tokens = match app.chat.try_lock() {
                Ok(session) => session.estimated_tokens(),
                // The running turn owns the conversation.
                Err(_) => previous.map_or(0, |(_, tokens)| tokens),
            };
            app.occupancy = Some((std::time::Instant::now(), tokens));
            tokens
        }
    };
    let context_limit = app.context_capacity().input_budget;
    draw_status_strip(
        ui,
        ctx,
        t,
        card_rect,
        app.turn_count,
        app.total_steps,
        &app.session_usage,
        &app.turn_usage,
        occupancy_tokens,
        context_limit,
        app.last_turn_secs,
    );

    // ---- Environment card ----------------------------------------------------
    if show_env {
        draw_env_card(app, ui, ctx, t, full, header_bottom);
    }
}

/// Everything that can change the height of an entry.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct LayoutKey {
    width: f32,
    scale: f32,
    lengths: [usize; 3],
    flags: [bool; 3],
}

#[allow(clippy::too_many_arguments)]
fn show_entry(
    ui: &mut Ui,
    t: &Theme,
    entry: &mut ChatEntry,
    idx: usize,
    content_w: f32,
    busy: bool,
    all: bool,
    line_gap: f32,
) {
    let key = LayoutKey {
        width: content_w,
        scale: ui.ctx().pixels_per_point(),
        // Text only ever grows while streaming, so lengths identify it.
        lengths: [entry.text.len(), entry.args.len(), entry.detail.len()],
        flags: [
            entry.expanded,
            entry.kind == ChatKind::ToolError,
            entry.turn_usage_label.is_some(),
        ],
    };
    let top = ui.cursor().top();
    let known = entry.measured.filter(|(k, _)| *k == key);
    // The same scope either way, so widget ids do not depend on scrolling.
    ui.push_id(idx, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, line_gap);
        if let Some((_, height)) = known.filter(|_| !all) {
            let margin = ui.clip_rect().height().max(200.0);
            let visible = ui.clip_rect().y_range().expand(margin);
            if top + height < visible.min || top > visible.max {
                ui.add_space(height);
                return;
            }
        }
        render_entry(ui, t, entry, idx, content_w, busy);
    });
    entry.measured = Some((key, ui.cursor().top() - top));
}

fn render_entry(
    ui: &mut Ui,
    t: &Theme,
    entry: &mut ChatEntry,
    idx: usize,
    content_w: f32,
    busy: bool,
) {
    match entry.kind {
        ChatKind::User => {
            let max_text_w = ((content_w * 0.72).min(600.0) - 28.0).max(120.0);
            let mut job =
                LayoutJob::simple(entry.text.clone(), font_regular(14.5), t.text, max_text_w);
            job.wrap.max_width = max_text_w;
            let galley = ui.ctx().fonts(|f| f.layout_job(job));
            let bubble_w = (galley.size().x + 28.0).clamp(48.0, max_text_w + 28.0);
            let bubble_h = galley.size().y + 22.0;
            let (outer, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), bubble_h + 32.0), Sense::hover());
            let bubble = Rect::from_min_size(
                pos2(outer.right() - bubble_w, outer.top()),
                vec2(bubble_w, bubble_h),
            );
            let p = ui.painter();
            p.rect_filled(bubble, CornerRadius::same(14), t.bubble);
            p.galley(bubble.min + vec2(14.0, 11.0), galley, t.text);
            let meta_y = bubble.bottom() + 13.0;
            let copy_rect =
                Rect::from_center_size(pos2(bubble.right() - 9.0, meta_y), vec2(22.0, 22.0));
            let copy_resp = ui
                .interact(copy_rect, ui.id().with(("copy-user", idx)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if copy_resp.hovered() {
                ui.painter()
                    .rect_filled(copy_rect, CornerRadius::same(6), t.row_hover);
            }
            paint_icon(
                ui.painter(),
                Rect::from_center_size(copy_rect.center(), vec2(13.0, 13.0)),
                Icon::Copy,
                t.text3,
                1.3,
            );
            if copy_resp.clicked() {
                ui.ctx().copy_text(entry.text.clone());
            }
            ui.painter().text(
                pos2(copy_rect.left() - 6.0, meta_y),
                Align2::RIGHT_CENTER,
                &entry.time,
                font_regular(11.5),
                t.text3,
            );
            ui.add_space(2.0);
        }
        ChatKind::Assistant => {
            if entry.text.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    ui.add(egui::Spinner::new().size(13.0).color(t.text2));
                    ui.label(
                        RichText::new("Thinking…")
                            .font(font_regular(12.5))
                            .color(t.text2),
                    );
                });
                ui.add_space(8.0);
                return;
            }
            render_markdown(ui, t, &entry.text, idx * 97 + 11);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_space(2.0);
                let copy = icon_button(ui, t, Icon::Copy, 26.0, Some(t.text3));
                if copy.on_hover_text("Copy reply").clicked() {
                    ui.ctx().copy_text(entry.text.clone());
                }
                let usage = entry.turn_usage_label.clone().unwrap_or_else(|| {
                    if busy {
                        "Turn usage pending…".to_string()
                    } else {
                        "Turn usage unavailable".to_string()
                    }
                });
                ui.label(RichText::new(usage).font(font_regular(11.5)).color(t.text3));
                ui.label(
                    RichText::new(&entry.time)
                        .font(font_regular(11.5))
                        .color(t.text3),
                );
            });
            ui.add_space(12.0);
        }
        ChatKind::Tool | ChatKind::ToolError => {
            let is_error = entry.kind == ChatKind::ToolError;
            let has_detail = !entry.detail.is_empty();
            let line = if has_detail {
                entry
                    .detail
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            let (row_rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(row_rect, CornerRadius::same(8), t.row_hover);
            }
            let cy = row_rect.center().y;
            let icon_col = if is_error { t.danger } else { t.text2 };
            let circle_bg = if is_error {
                blend(t.bg, t.danger, 0.12)
            } else {
                t.card_soft
            };
            p.circle_filled(pos2(row_rect.left() + 15.0, cy), 11.0, circle_bg);
            paint_icon(
                p,
                Rect::from_center_size(pos2(row_rect.left() + 15.0, cy), vec2(13.0, 13.0)),
                if is_error { Icon::Alert } else { Icon::Wrench },
                icon_col,
                1.4,
            );
            let name_w = paint_elided(
                p,
                Rect::from_min_max(
                    pos2(row_rect.left() + 34.0, row_rect.top()),
                    pos2(row_rect.left() + 200.0, row_rect.bottom()),
                ),
                &entry.text,
                font_mono(12.5),
                if is_error { t.danger } else { t.text },
                ui.ctx(),
            );
            if !entry.args.is_empty() {
                paint_elided(
                    p,
                    Rect::from_min_max(
                        pos2(row_rect.left() + 34.0 + name_w + 10.0, row_rect.top()),
                        pos2(row_rect.right() - 200.0, row_rect.bottom()),
                    ),
                    &entry.args,
                    font_mono(11.5),
                    t.text3,
                    ui.ctx(),
                );
            }
            if has_detail {
                paint_elided(
                    p,
                    Rect::from_min_max(
                        pos2(row_rect.right() - 190.0, row_rect.top()),
                        pos2(row_rect.right() - 24.0, row_rect.bottom()),
                    ),
                    &line,
                    font_regular(11.5),
                    if is_error { t.danger } else { t.text3 },
                    ui.ctx(),
                );
            } else if busy {
                p.text(
                    pos2(row_rect.right() - 24.0, cy),
                    Align2::RIGHT_CENTER,
                    "running…",
                    font_regular(11.5),
                    t.text3,
                );
            }
            let chev = Rect::from_center_size(pos2(row_rect.right() - 11.0, cy), vec2(12.0, 12.0));
            paint_icon(
                p,
                chev,
                if entry.expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                t.text3,
                1.3,
            );
            if resp.clicked() && has_detail {
                entry.expanded = !entry.expanded;
            }
            if entry.expanded {
                let mut out = String::new();
                if !entry.args.is_empty() {
                    out.push_str("args: ");
                    out.push_str(&entry.args);
                    out.push_str("\n\n");
                }
                out.push_str(&entry.detail);
                ui.add_space(2.0);
                egui::Frame::new()
                    .fill(t.code_bg)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(10)
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt(("harness-tool-detail", idx))
                            .max_height(220.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(out)
                                            .font(font_mono(12.0))
                                            .color(if is_error { t.danger } else { t.text2 }),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            });
                    });
                ui.add_space(4.0);
            }
            ui.add_space(2.0);
        }
        ChatKind::Error => {
            egui::Frame::new()
                .fill(blend(t.bg, t.danger, 0.08))
                .stroke(Stroke::new(1.0, blend(t.bg, t.danger, 0.35)))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(&entry.text)
                                .font(font_regular(13.5))
                                .color(t.danger),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            ui.add_space(10.0);
        }
        ChatKind::Info => {
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(ui.cursor().min + vec2(8.0, 9.0), vec2(14.0, 14.0)),
                    Icon::Info,
                    t.text3,
                    1.4,
                );
                ui.add_space(22.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&entry.text)
                            .font(font_regular(12.5))
                            .color(t.text3),
                    )
                    .wrap(),
                );
            });
            ui.add_space(8.0);
        }
    }
}

fn trajectory_view(ui: &mut Ui, ctx: &egui::Context, t: &Theme, rect: Rect, entries: &[ChatEntry]) {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)), |ui| {
        ScrollArea::vertical()
            .id_salt("harness-trajectory")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail = ui.available_width();
                let content_w = (avail - 48.0).max(240.0).min(800.0);
                let pad = ((avail - content_w) / 2.0).max(24.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);
                        ui.add_space(16.0);
                        let mut step = 0usize;
                        for e in entries {
                            if !matches!(e.kind, ChatKind::Tool | ChatKind::ToolError) {
                                continue;
                            }
                            step += 1;
                            let is_error = e.kind == ChatKind::ToolError;
                            egui::Frame::new()
                                .fill(t.card_soft)
                                .stroke(Stroke::new(1.0, t.border))
                                .corner_radius(12)
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let g = ctx.fonts(|f| {
                                            f.layout_no_wrap(step.to_string(), font_mono(11.5), t.text3)
                                        });
                                        let (r, _) = ui.allocate_exact_size(vec2(24.0, 22.0), Sense::hover());
                                        ui.painter().rect_filled(r, CornerRadius::same(6), t.card);
                                        ui.painter().galley(
                                            r.center() - g.size() / 2.0,
                                            g,
                                            t.text3,
                                        );
                                        ui.label(
                                            RichText::new(&e.text)
                                                .font(font_mono(12.5))
                                                .color(if is_error { t.danger } else { t.text }),
                                        );
                                        if is_error {
                                            ui.label(RichText::new("failed").font(font_regular(11.5)).color(t.danger));
                                        } else if e.detail.is_empty() {
                                            ui.label(RichText::new("running").font(font_regular(11.5)).color(t.text3));
                                        } else {
                                            ui.label(RichText::new("completed").font(font_regular(11.5)).color(t.ok));
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(&e.time).font(font_regular(11.5)).color(t.text3));
                                        });
                                    });
                                    if !e.args.is_empty() {
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("args  {}", e.args))
                                                    .font(font_mono(11.5))
                                                    .color(t.text2),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                    }
                                    if !e.detail.is_empty() {
                                        ui.add_space(6.0);
                                        egui::Frame::new()
                                            .fill(t.code_bg)
                                            .stroke(Stroke::new(1.0, t.border))
                                            .corner_radius(8)
                                            .inner_margin(Margin::same(10))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(truncate(&e.detail, 1400))
                                                            .font(font_mono(11.5))
                                                            .color(if is_error { t.danger } else { t.text2 }),
                                                    )
                                                    .wrap()
                                                    .selectable(true),
                                                );
                                            });
                                    }
                                });
                            ui.add_space(10.0);
                        }
                        if step == 0 {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("No trajectory steps yet")
                                        .font(font_medium(15.0))
                                        .color(t.text2),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Tool calls and their results will appear here as the agent works.")
                                        .font(font_regular(12.5))
                                        .color(t.text3),
                                );
                            });
                        }
                        ui.add_space(20.0);
                    });
                });
            });
    });
}

fn draw_task_strip(
    ui: &mut Ui,
    ctx: &egui::Context,
    t: &Theme,
    rect: Rect,
    plan_mode: bool,
    goal: Option<&crate::task_state::Goal>,
    todos: &[crate::task_state::TodoItem],
) {
    let p = ui.painter();
    let mut x = rect.left();
    let cy = rect.center().y;
    let mut chip = |text: String, fg: Color32, bg: Color32, max_w: f32| {
        let galley = ctx.fonts(|f| {
            let mut job = LayoutJob::simple_singleline(text.clone(), font_regular(11.5), fg);
            job.wrap = egui::text::TextWrapping {
                max_width: max_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            f.layout_job(job)
        });
        let w = galley.size().x + 18.0;
        let h = 24.0;
        if x + w > rect.right() + 0.5 {
            return;
        }
        let r = Rect::from_min_size(pos2(x, cy - h / 2.0), vec2(w, h));
        p.rect_filled(r, CornerRadius::same(8), bg);
        p.galley(pos2(r.left() + 9.0, cy - galley.size().y / 2.0), galley, fg);
        x += w + 6.0;
    };
    if plan_mode {
        chip("Plan mode".into(), t.accent_text, t.accent_soft, 120.0);
    }
    if let Some(goal) = goal {
        chip(
            format!("Goal [{}] {}", goal.status, truncate(&goal.objective, 44)),
            t.text2,
            t.card_soft,
            300.0,
        );
    }
    for todo in todos.iter().take(4) {
        let mark = match todo.status.as_str() {
            "completed" => "✓",
            "in_progress" => "◐",
            _ => "○",
        };
        chip(
            format!("{mark} {}", truncate(&todo.content, 34)),
            t.text,
            t.card_soft,
            220.0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_status_strip(
    ui: &mut Ui,
    ctx: &egui::Context,
    t: &Theme,
    card: Rect,
    turns: u32,
    steps: usize,
    session_usage: &SessionUsage,
    turn_usage: &SessionUsage,
    occupancy_tokens: usize,
    context_limit: usize,
    last_secs: Option<f32>,
) {
    let p = ui.painter();
    let cy = card.bottom() + 19.0;
    let left = card.left() + 4.0;
    // Left: turns / steps / duration
    paint_icon(
        p,
        Rect::from_center_size(pos2(left + 7.0, cy), vec2(13.0, 13.0)),
        Icon::Refresh,
        t.text3,
        1.3,
    );
    let mut txt = format!("{turns} turns {steps} steps");
    if let Some(s) = last_secs {
        txt.push_str(&format!(" · {:.0}s", s.max(1.0)));
    }
    p.text(
        pos2(left + 18.0, cy),
        Align2::LEFT_CENTER,
        txt,
        font_regular(11.5),
        t.text3,
    );

    // Middle: provider-reported session and current-turn token usage
    if card.width() > 520.0 {
        let mut tok_txt = format_session_usage_label(session_usage);
        if session_usage.total_tokens > 0 || session_usage.requests > 0 {
            if turn_usage.total_tokens > 0 || turn_usage.requests > 0 {
                if turn_usage.total_tokens == 0 && turn_usage.requests > 0 {
                    tok_txt.push_str(" · Turn usage unavailable");
                } else {
                    tok_txt.push_str(&format!(" · Turn {} tok", turn_usage.total_tokens));
                }
            }
        }
        paint_elided(
            p,
            Rect::from_min_max(
                pos2(card.left() + 300.0, cy - 9.0),
                pos2(card.right() - 82.0, cy + 9.0),
            ),
            &tok_txt,
            font_regular(11.5),
            t.text3,
            ctx,
        );
    }

    // Right: estimated context occupancy ring + percentage
    let pct = if context_limit == 0 {
        0.0
    } else {
        ((occupancy_tokens as f32 / context_limit as f32) * 100.0).clamp(0.0, 100.0)
    };
    let ring_c = pos2(card.right() - 52.0, cy);
    p.circle_stroke(ring_c, 5.0, Stroke::new(1.4, t.border_strong));
    let frac = (pct / 100.0).max(0.02);
    let pts = arc_for(
        ring_c,
        5.0,
        -std::f32::consts::FRAC_PI_2,
        -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac,
    );
    p.add(Shape::line(pts, Stroke::new(1.4, t.text2)));
    p.text(
        pos2(card.right(), cy),
        Align2::RIGHT_CENTER,
        format!("{pct:.0}%"),
        font_regular(11.5),
        t.text3,
    );
    let _ = ctx;
}

fn arc_for(center: Pos2, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let mut out = Vec::new();
    let n = 20;
    for i in 0..=n {
        let a = a0 + (a1 - a0) * i as f32 / n as f32;
        out.push(pos2(center.x + r * a.cos(), center.y + r * a.sin()));
    }
    out
}

fn draw_env_card(
    app: &mut IdeApp,
    ui: &mut Ui,
    ctx: &egui::Context,
    t: &Theme,
    full: Rect,
    header_bottom: f32,
) {
    let w = 304.0;
    let h = 118.0;
    let rect = Rect::from_min_size(
        pos2(full.right() - 24.0 - w, header_bottom + 12.0),
        vec2(w, h),
    );
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::same(12), t.card_soft);
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, t.border),
        StrokeKind::Inside,
    );

    p.text(
        pos2(rect.left() + 14.0, rect.top() + 19.0),
        Align2::LEFT_CENTER,
        "Environment",
        font_regular(11.5),
        t.text2,
    );

    // Workspace row
    let row2 = rect.top() + 46.0;
    paint_icon(
        &p,
        Rect::from_center_size(pos2(rect.left() + 22.0, row2), vec2(16.0, 16.0)),
        Icon::Folder,
        t.text2,
        1.5,
    );
    let ws_name = app
        .runtime
        .workspace_root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "workspace".into());
    let name_text = format!("default-workspace");
    let name_w = measure(ui, &name_text, font_medium(12.5));
    p.text(
        pos2(rect.left() + 36.0, row2),
        Align2::LEFT_CENTER,
        &name_text,
        font_medium(12.5),
        t.text,
    );
    let path_text = format!(" · {} · {}", ws_name, app.runtime.workspace_root.display());
    paint_elided(
        &p,
        Rect::from_min_max(
            pos2(rect.left() + 36.0 + name_w + 2.0, row2 - 9.0),
            pos2(rect.right() - 30.0, row2 + 9.0),
        ),
        &path_text,
        font_regular(12.0),
        t.text3,
        ctx,
    );
    paint_icon(
        &p,
        Rect::from_center_size(pos2(rect.right() - 18.0, row2), vec2(14.0, 14.0)),
        Icon::Ellipsis,
        t.text2,
        1.3,
    );

    // Repository health row + Retry button. Freefall is an independent
    // optional service and must never determine whether Git status looks healthy.
    let row3 = rect.top() + 74.0;
    let git_health = app.git_health;
    let (icon, status_col, status_text) = match git_health {
        GitHealth::Loading => (
            Icon::Refresh,
            t.text2,
            "Checking repository status…".to_string(),
        ),
        GitHealth::Clean => (Icon::Check, t.text2, "Repository clean".to_string()),
        GitHealth::Changed => (
            Icon::Check,
            t.text2,
            format!(
                "Repository: {} changed file(s)",
                app.review_changed_files.len()
            ),
        ),
        GitHealth::Unavailable => (Icon::Alert, t.warn, "Git unavailable".to_string()),
        GitHealth::Failed => (
            Icon::Alert,
            t.danger,
            "Repository status failed".to_string(),
        ),
    };
    paint_icon(
        &p,
        Rect::from_center_size(pos2(rect.left() + 22.0, row3), vec2(15.0, 15.0)),
        icon,
        status_col,
        1.5,
    );
    let suffix = if app.git_stale { " · stale" } else { "" };
    let row3_text = format!("{status_text}{suffix}");
    paint_elided(
        &p,
        Rect::from_min_max(
            pos2(rect.left() + 36.0, row3 - 9.0),
            pos2(rect.right() - 82.0, row3 + 9.0),
        ),
        &row3_text,
        font_regular(12.5),
        status_col,
        ctx,
    );
    let retry_w = 54.0;
    let retry_rect = Rect::from_min_size(
        pos2(rect.right() - 14.0 - retry_w, row3 - 12.0),
        vec2(retry_w, 24.0),
    );
    let retry_resp = ui
        .interact(retry_rect, Id::new("harness-env-retry"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(
        retry_rect,
        CornerRadius::same(8),
        if retry_resp.hovered() {
            t.row_hover
        } else {
            t.card
        },
    );
    p.rect_stroke(
        retry_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, t.border_strong),
        StrokeKind::Inside,
    );
    p.text(
        retry_rect.center(),
        Align2::CENTER_CENTER,
        if git_health == GitHealth::Loading {
            "…"
        } else {
            "Retry"
        },
        font_regular(12.0),
        t.text,
    );
    let retry_clicked = retry_resp.clicked();

    // Subtext row: actionable Git result, with independent Freefall/model info.
    let row4 = rect.top() + 100.0;
    let ff = app.runtime.freefall_status();
    let freefall_label = if !ff.enabled {
        "Freefall disabled".to_string()
    } else if ff.connected {
        format!("Freefall connected ({} tools)", ff.tool_count)
    } else {
        "Freefall not connected".to_string()
    };
    let sub = match app.git_health {
        GitHealth::Unavailable | GitHealth::Failed => format!(
            "{} · {}",
            app.git_error
                .clone()
                .unwrap_or_else(|| "Retry to check repository status".into()),
            freefall_label
        ),
        GitHealth::Loading => format!("{} · {}", app.chat_model, freefall_label),
        GitHealth::Clean | GitHealth::Changed => format!(
            "{} · {} · {} tools · {}",
            app.chat_model,
            app.chat_provider,
            app.runtime.registry.len(),
            freefall_label
        ),
    };
    paint_elided(
        &p,
        Rect::from_min_max(
            pos2(rect.left() + 36.0, row4 - 9.0),
            pos2(rect.right() - 14.0, row4 + 9.0),
        ),
        &sub,
        font_regular(11.5),
        t.text3,
        ctx,
    );
    if retry_clicked {
        // Git Retry only refreshes repository status. It never reconnects or
        // registers Freefall tools.
        app.refresh_review_summary();
        app.status = git_retry_status_message(
            app.git_health,
            app.review_changed_files.len(),
            app.git_error.as_deref(),
        );
        let _ = ctx;
    }
}

// ---------------------------------------------------------------------------
// Governed-action approval modal
// ---------------------------------------------------------------------------

pub fn approval_modal(app: &mut IdeApp, ctx: &egui::Context, t: &Theme) {
    if app.pending_approvals.is_empty() {
        return;
    }
    let now = chrono::Utc::now();
    let (tool, effect, mode, scope, remaining_secs, queued, args_preview, expired) = {
        let pending = app.pending_approvals.front().expect("checked non-empty");
        let request = &pending.request;
        let args = serde_json::to_string_pretty(&request.arguments)
            .unwrap_or_else(|_| request.arguments.to_string());
        (
            request.tool.clone(),
            request.effect.clone(),
            request.mode.clone(),
            request.scope.as_str().to_string(),
            (request.expires_at - now).num_seconds().max(0),
            app.pending_approvals.len(),
            crate::tools::truncate_chars(&args, 3000),
            request.is_expired(now),
        )
    };
    if expired {
        app.resolve_next_approval(false, Some("approval request expired"));
        return;
    }

    let mut decision: Option<bool> = None;
    egui::Area::new(Id::new("harness-approval-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let (_, _resp) = ui.allocate_exact_size(ctx.screen_rect().size(), Sense::click());
            ui.painter().rect_filled(ctx.screen_rect(), 0.0, t.backdrop);
        });
    egui::Area::new(Id::new("harness-approval-modal"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(t.popup_bg)
                .stroke(Stroke::new(1.0, t.border_strong))
                .corner_radius(20)
                .inner_margin(Margin::same(22))
                .shadow(t.overlay_shadow)
                .show(ui, |ui| {
                    ui.set_width(580.0);
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 13.0, t.warn);
                        paint_icon(
                            ui.painter(),
                            r.shrink(6.0),
                            Icon::Alert,
                            t.bg,
                            1.4,
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Harness needs approval")
                                .font(font_medium(15.0))
                                .color(t.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if queued > 1 {
                                ui.label(
                                    RichText::new(format!("1 of {queued} pending"))
                                        .font(font_regular(11.5))
                                        .color(t.text3),
                                );
                            }
                            if icon_button(ui, t, Icon::X, 28.0, Some(t.text2)).clicked() {
                                decision = Some(false);
                            }
                        });
                    });
                    hairline(ui, t);
                    ui.label(
                        RichText::new(format!("{tool} · {effect}"))
                            .font(font_medium(14.0))
                            .color(t.text),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Mode {mode} · Scope {scope} · expires in {remaining_secs}s · one action only"
                        ))
                        .font(font_regular(12.0))
                        .color(t.text2),
                    );
                    ui.label(
                        RichText::new(
                            "Review the exact arguments below. Approval is one-shot, expiring, and revalidated by the execution engine before the tool runs. Spoken instructions never approve an action.",
                        )
                        .font(font_regular(11.5))
                        .color(t.text3),
                    );
                    ScrollArea::vertical()
                        .id_salt("harness-approval-args")
                        .max_height(260.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Frame::new()
                                .fill(t.code_bg)
                                .stroke(Stroke::new(1.0, t.border))
                                .corner_radius(10)
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(args_preview)
                                                .font(font_mono(11.5))
                                                .color(t.text2),
                                        )
                                        .selectable(true),
                                    );
                                });
                        });
                    hairline(ui, t);
                    ui.horizontal(|ui| {
                        if button(ui, t, "Approve once", Some(Icon::Check), true).clicked() {
                            decision = Some(true);
                        }
                        if button(ui, t, "Deny", Some(Icon::X), false).clicked() {
                            decision = Some(false);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new("Deny is the default on timeout or cancel")
                                    .font(font_regular(11.0))
                                    .color(t.text3),
                            );
                        });
                    });
                });
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        // Escape is fail-closed for every queued request, not just the front
        // modal; no pending approval may remain executable after dismissal.
        app.deny_all_pending_approvals("denied by user (Escape)");
        return;
    }
    if let Some(approved) = decision {
        app.resolve_next_approval(
            approved,
            if approved {
                None
            } else {
                Some("denied by user")
            },
        );
    }
}

// ---------------------------------------------------------------------------
// ask_user_question modal
// ---------------------------------------------------------------------------

pub fn question_modal(app: &mut IdeApp, ctx: &egui::Context, t: &Theme) {
    if app.pending_question.is_none() {
        return;
    }
    let mut submit = false;
    let mut skip = false;

    // Dim backdrop that swallows clicks.
    egui::Area::new(Id::new("harness-question-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let (_, _resp) = ui.allocate_exact_size(ctx.screen_rect().size(), Sense::click());
            ui.painter().rect_filled(ctx.screen_rect(), 0.0, t.backdrop);
        });

    if let Some(pq) = app.pending_question.as_mut() {
        egui::Area::new(Id::new("harness-question-modal"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(t.popup_bg)
                    .stroke(Stroke::new(1.0, t.border_strong))
                    .corner_radius(20)
                    .inner_margin(Margin::same(22))
                    .shadow(t.overlay_shadow)
                    .show(ui, |ui| {
                        ui.set_width(560.0);
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 13.0, t.accent_soft);
                            paint_icon(ui.painter(), r.shrink(6.0), Icon::Sparkle, t.accent, 1.2);
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Harness needs your input")
                                    .font(font_medium(15.0))
                                    .color(t.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(ui, t, Icon::X, 28.0, Some(t.text2)).clicked() {
                                    skip = true;
                                }
                            });
                        });
                        hairline(ui, t);
                        ScrollArea::vertical()
                            .id_salt("harness-question-scroll")
                            .max_height(420.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (qi, q) in pq.questions.iter().enumerate() {
                                    let text =
                                        q.get("question").and_then(Value::as_str).unwrap_or("");
                                    if let Some(header) = q
                                        .get("header")
                                        .and_then(Value::as_str)
                                        .filter(|h| !h.trim().is_empty())
                                    {
                                        ui.label(
                                            RichText::new(header.to_uppercase())
                                                .font(font_medium(10.5))
                                                .color(t.text3),
                                        );
                                        ui.add_space(2.0);
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(text)
                                                .font(font_medium(14.0))
                                                .color(t.text),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(4.0);
                                    let options = q
                                        .get("options")
                                        .and_then(Value::as_array)
                                        .cloned()
                                        .unwrap_or_default();
                                    let multi = q
                                        .get("multiSelect")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    for opt in &options {
                                        let label = opt
                                            .get("label")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string();
                                        let desc = opt
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string();
                                        let selected = pq.selected[qi].contains(&label);
                                        let (rect, resp) = ui.allocate_exact_size(
                                            vec2(
                                                ui.available_width(),
                                                if desc.is_empty() { 38.0 } else { 54.0 },
                                            ),
                                            Sense::click(),
                                        );
                                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                        let p = ui.painter();
                                        let fill = if selected {
                                            t.accent_soft
                                        } else if resp.hovered() {
                                            t.row_hover
                                        } else {
                                            t.bg
                                        };
                                        let stroke =
                                            if selected { t.accent } else { t.border_strong };
                                        p.rect_filled(rect, CornerRadius::same(10), fill);
                                        p.rect_stroke(
                                            rect,
                                            CornerRadius::same(10),
                                            Stroke::new(1.0, stroke),
                                            StrokeKind::Inside,
                                        );
                                        // radio / checkbox marker
                                        let mc = pos2(rect.left() + 20.0, rect.center().y);
                                        if multi {
                                            let sq = Rect::from_center_size(mc, vec2(16.0, 16.0));
                                            p.rect_filled(
                                                sq,
                                                CornerRadius::same(4),
                                                if selected { t.accent } else { t.bg },
                                            );
                                            p.rect_stroke(
                                                sq,
                                                CornerRadius::same(4),
                                                Stroke::new(
                                                    1.2,
                                                    if selected {
                                                        t.accent
                                                    } else {
                                                        t.border_strong
                                                    },
                                                ),
                                                StrokeKind::Inside,
                                            );
                                            if selected {
                                                paint_icon(
                                                    p,
                                                    sq.shrink(3.0),
                                                    Icon::Check,
                                                    Color32::WHITE,
                                                    1.6,
                                                );
                                            }
                                        } else {
                                            p.circle_filled(
                                                mc,
                                                8.0,
                                                if selected { t.accent } else { t.bg },
                                            );
                                            p.circle_stroke(
                                                mc,
                                                8.0,
                                                Stroke::new(
                                                    1.2,
                                                    if selected {
                                                        t.accent
                                                    } else {
                                                        t.border_strong
                                                    },
                                                ),
                                            );
                                            if selected {
                                                p.circle_filled(mc, 3.5, Color32::WHITE);
                                            }
                                        }
                                        if desc.is_empty() {
                                            p.text(
                                                pos2(rect.left() + 38.0, rect.center().y),
                                                Align2::LEFT_CENTER,
                                                &label,
                                                font_regular(13.5),
                                                t.text,
                                            );
                                        } else {
                                            p.text(
                                                pos2(rect.left() + 38.0, rect.top() + 18.0),
                                                Align2::LEFT_CENTER,
                                                &label,
                                                font_medium(13.0),
                                                t.text,
                                            );
                                            paint_elided(
                                                p,
                                                Rect::from_min_max(
                                                    pos2(rect.left() + 38.0, rect.top() + 26.0),
                                                    pos2(rect.right() - 10.0, rect.bottom()),
                                                ),
                                                &desc,
                                                font_regular(11.5),
                                                t.text3,
                                                ui.ctx(),
                                            );
                                        }
                                        if resp.clicked() {
                                            if multi {
                                                if let Some(pos) =
                                                    pq.selected[qi].iter().position(|l| l == &label)
                                                {
                                                    pq.selected[qi].remove(pos);
                                                } else {
                                                    pq.selected[qi].push(label.clone());
                                                }
                                            } else {
                                                pq.selected[qi] = vec![label.clone()];
                                            }
                                        }
                                        ui.add_space(2.0);
                                    }
                                    ui.add_space(4.0);
                                    let field_w = (ui.available_width() - 22.0).max(120.0);
                                    text_field(
                                        ui,
                                        t,
                                        &mut pq.free_text[qi],
                                        if options.is_empty() {
                                            "Your answer"
                                        } else {
                                            "Or type a custom answer"
                                        },
                                        field_w,
                                    );
                                    ui.add_space(8.0);
                                }
                            });
                        hairline(ui, t);
                        ui.horizontal(|ui| {
                            if button(ui, t, "Submit answers", Some(Icon::Check), true).clicked() {
                                submit = true;
                            }
                            if button(ui, t, "Skip", None, false).clicked() {
                                skip = true;
                            }
                        });
                    });
            });
    }

    if submit || skip {
        let Some(pq) = app.pending_question.take() else {
            return;
        };
        let mut answers = serde_json::Map::new();
        if !skip {
            for (qi, q) in pq.questions.iter().enumerate() {
                let id = q
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                let free = pq.free_text.get(qi).map(|s| s.trim()).unwrap_or("");
                let opts = &pq.selected[qi];
                let value = if !free.is_empty() {
                    json!(free)
                } else if opts.len() == 1 {
                    json!(opts[0])
                } else if opts.is_empty() {
                    continue;
                } else {
                    json!(opts)
                };
                answers.insert(id, value);
            }
        }
        if let Some(reply) = pq.reply {
            let result = if skip {
                json!({ "answers": {}, "skipped": true })
            } else {
                json!({ "answers": answers })
            };
            let _ = reply.send(Ok(result));
        }
        app.status = if skip {
            "Question skipped".into()
        } else {
            "Answers sent to Harness".into()
        };
    }
}
