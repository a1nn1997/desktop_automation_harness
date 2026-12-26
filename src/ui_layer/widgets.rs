//! Reusable Harness-styled widgets and the lightweight markdown renderer.
#![allow(dead_code)]

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id,
    Layout, Margin, Pos2, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, Ui, Vec2,
};
use egui::text::{LayoutJob, TextFormat};
use std::sync::Arc;

use super::theme::*;

pub fn fmt(font: FontId, color: Color32) -> TextFormat {
    TextFormat {
        font_id: font,
        color,
        ..Default::default()
    }
}

pub fn hairline(ui: &mut Ui, t: &Theme) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(rect.left(), rect.center().y),
            pos2(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0, t.border),
    );
}

pub fn hspace(ui: &mut Ui, h: f32) {
    ui.add_space(h);
}

/// Full-width painter-ready rounded box used for cards.
pub fn card_frame(t: &Theme, radius: u8) -> Frame {
    Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(16))
}

/// Text button with optional leading icon (primary = filled black/white).
pub fn button(ui: &mut Ui, t: &Theme, label: &str, icon: Option<Icon>, primary: bool) -> Response {
    button_full(ui, t, label, icon, primary, true, 36.0, 14.0)
}

pub fn button_enabled(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    icon: Option<Icon>,
    primary: bool,
    enabled: bool,
) -> Response {
    button_full(ui, t, label, icon, primary, enabled, 36.0, 14.0)
}

#[allow(clippy::too_many_arguments)]
pub fn button_full(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    icon: Option<Icon>,
    primary: bool,
    enabled: bool,
    height: f32,
    pad_x: f32,
) -> Response {
    let font = font_medium(13.0);
    let text_color = if primary { t.btn_primary_fg } else { t.text };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), text_color);
    let text_w = galley.size().x;
    let icon_w = if icon.is_some() { 16.0 + 6.0 } else { 0.0 };
    let width = (pad_x * 2.0 + icon_w + text_w).max(44.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let resp = resp.on_hover_cursor(if enabled {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Default
    });
    let hovered = resp.hovered() && enabled;
    let p = ui.painter();
    let radius = CornerRadius::same(10);
    if primary {
        let fill = if !enabled {
            blend(t.btn_primary_bg, t.card_soft, 0.55)
        } else if hovered {
            t.btn_primary_hover
        } else {
            t.btn_primary_bg
        };
        p.rect_filled(rect, radius, fill);
    } else {
        let fill = if hovered {
            t.row_hover
        } else {
            t.btn_secondary_bg
        };
        p.rect_filled(rect, radius, fill);
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, t.border_strong),
            StrokeKind::Inside,
        );
    }
    let fg = if enabled { text_color } else { t.text_disabled };
    let content_w = icon_w + text_w;
    let x = rect.center().x - content_w / 2.0;
    if let Some(icon) = icon {
        let irect = Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0));
        paint_icon(p, irect, icon, fg, 1.55);
    }
    p.text(
        pos2(x + icon_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp
}

/// Small square icon button (24-32px) with a subtle hover pill.
pub fn icon_button(
    ui: &mut Ui,
    t: &Theme,
    icon: Icon,
    size: f32,
    color: Option<Color32>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(8), t.row_hover);
    }
    let col = color.unwrap_or(t.text2);
    let irect = Rect::from_center_size(rect.center(), Vec2::splat((size * 0.56).min(18.0)));
    paint_icon(p, irect, icon, col, 1.5);
    resp
}

/// Harness pill toggle switch.
pub fn toggle_switch(ui: &mut Ui, t: &Theme, on: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    let track = if on { t.toggle_on } else { t.toggle_off };
    p.rect_filled(rect, CornerRadius::same(10), track);
    let cx = if on {
        rect.right() - 10.0
    } else {
        rect.left() + 10.0
    };
    let knob = if on {
        t.toggle_knob_on
    } else {
        t.toggle_knob_off
    };
    p.circle_filled(pos2(cx, rect.center().y), 8.0, knob);
    if !on {
        p.circle_stroke(
            pos2(cx, rect.center().y),
            8.0,
            Stroke::new(1.0, t.border_strong),
        );
    }
    resp
}

/// Small painted choice pill; returns Some(selected) when clicked.
pub fn clickable_pill(ui: &mut Ui, t: &Theme, label: &str, selected: bool) -> Option<bool> {
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_regular(11.5), t.text);
    let size = g.size() + vec2(16.0, 9.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(8),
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
        CornerRadius::same(8),
        Stroke::new(1.0, if selected { t.accent } else { t.border_strong }),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        if selected {
            font_medium(11.5)
        } else {
            font_regular(11.5)
        },
        if selected { t.accent_text } else { t.text2 },
    );
    if resp.clicked() {
        Some(!selected)
    } else {
        None
    }
}

/// Toggle switch drawn at an explicit rect (for custom painted rows).
pub fn switch_at(ui: &mut Ui, id: Id, rect: Rect, t: &Theme, on: bool) -> Response {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter().clone();
    let track = if on { t.toggle_on } else { t.toggle_off };
    p.rect_filled(rect, CornerRadius::same(10), track);
    let cx = if on {
        rect.right() - 10.0
    } else {
        rect.left() + 10.0
    };
    let knob = if on {
        t.toggle_knob_on
    } else {
        t.toggle_knob_off
    };
    p.circle_filled(pos2(cx, rect.center().y), 8.0, knob);
    if !on {
        p.circle_stroke(
            pos2(cx, rect.center().y),
            8.0,
            Stroke::new(1.0, t.border_strong),
        );
    }
    resp
}

/// Segmented control (Installed / Connectors / Discover style).
pub fn segmented(ui: &mut Ui, t: &Theme, labels: &[&str], selected: usize) -> Option<usize> {
    let mut widths = Vec::with_capacity(labels.len());
    for label in labels {
        let g = ui
            .painter()
            .layout_no_wrap((*label).to_owned(), font_regular(13.0), t.text);
        widths.push(g.size().x + 34.0);
    }
    let total: f32 = widths.iter().sum::<f32>() + 8.0;
    let (rect, _) = ui.allocate_exact_size(vec2(total, 38.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), t.seg_track);
    let mut x = rect.left() + 4.0;
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let w = widths[i];
        let srect = Rect::from_min_size(pos2(x, rect.top() + 4.0), vec2(w, rect.height() - 8.0));
        let resp = ui.interact(
            srect,
            ui.id().with(("harness-seg", label, i)),
            Sense::click(),
        );
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if i == selected {
            p.rect_filled(srect, CornerRadius::same(9), t.seg_selected);
            p.rect_stroke(
                srect,
                CornerRadius::same(9),
                Stroke::new(1.0, t.seg_border),
                StrokeKind::Inside,
            );
        }
        let color = if i == selected { t.text } else { t.text2 };
        let font = if i == selected {
            font_bold(13.0)
        } else {
            font_regular(13.0)
        };
        p.text(srect.center(), Align2::CENTER_CENTER, *label, font, color);
        if resp.clicked() && i != selected {
            clicked = Some(i);
        }
        x += w;
    }
    clicked
}

/// Rounded single-line input field.
pub fn text_field(ui: &mut Ui, t: &Theme, value: &mut String, hint: &str, width: f32) -> Response {
    Frame::new()
        .fill(t.input_bg)
        .stroke(Stroke::new(1.0, t.border_strong))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(value)
                    .frame(false)
                    .hint_text(RichText::new(hint).color(t.text3).font(font_regular(13.5)))
                    .font(font_regular(13.5))
                    .text_color(t.text)
                    .desired_width(width)
                    .margin(Margin::ZERO),
            )
        })
        .inner
}

/// Draw a small rounded badge at `pos` and return its painted rect.
#[allow(clippy::too_many_arguments)]
pub fn badge(
    ctx: &egui::Context,
    p: &egui::Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    fg: Color32,
    bg: Color32,
    pad_x: f32,
    pad_y: f32,
    radius: u8,
) -> Rect {
    let galley = ctx.fonts(|f| f.layout_no_wrap(text.to_owned(), font, fg));
    let size = galley.size() + vec2(pad_x * 2.0, pad_y * 2.0);
    let rect = Rect::from_min_size(pos, size);
    p.rect_filled(rect, CornerRadius::same(radius), bg);
    p.galley(pos2(pos.x + pad_x, pos.y + pad_y), galley, fg);
    rect
}

/// Backdrop that closes an open popover when clicking anywhere outside it.
/// Must be called before the popup `Area` so the popup sits on top.
pub fn popover_backdrop(ctx: &egui::Context, id: &str) -> bool {
    let mut clicked = false;
    egui::Area::new(Id::new((id, "backdrop")))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(ctx.screen_rect().size(), Sense::click());
            if resp.clicked() {
                clicked = true;
            }
        });
    clicked
}

/// Outlined popup container frame.
pub fn popup_frame(t: &Theme) -> Frame {
    Frame::new()
        .fill(t.popup_bg)
        .stroke(Stroke::new(1.0, t.border_strong))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(6))
        .shadow(t.overlay_shadow)
}

/// A single custom-painted menu row. Returns the click response.
pub fn menu_row(ui: &mut Ui, t: &Theme, icon: Icon, label: &str, trailing: &str) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width().max(180.0), 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(
            rect.shrink2(vec2(0.0, 1.0)),
            CornerRadius::same(8),
            t.row_hover,
        );
    }
    let irect =
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(16.0));
    paint_icon(p, irect, icon, t.text2, 1.5);
    paint_elided(
        p,
        Rect::from_min_max(
            pos2(rect.left() + 40.0, rect.top()),
            pos2(rect.right() - 8.0, rect.bottom()),
        ),
        label,
        font_regular(13.5),
        t.text,
        ui.ctx(),
    );
    if !trailing.is_empty() {
        p.text(
            pos2(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            trailing,
            font_regular(12.0),
            t.text3,
        );
    }
    resp
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

/// Minimal GitHub-flavored markdown renderer for assistant replies: headings,
/// lists, quotes, fenced code blocks with copy buttons, inline bold/code/links.
pub fn render_markdown(ui: &mut Ui, t: &Theme, text: &str, base_id: usize) {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    let mut block_idx = 0usize;
    let mut in_code = false;
    let mut lang = String::new();
    let mut code_lines: Vec<&str> = Vec::new();

    ui.spacing_mut().item_spacing.y = 5.0;

    while i < lines.len() {
        let raw = lines[i];
        if !in_code {
            let trimmed = raw.trim_start();
            if let Some(rest) = trimmed.strip_prefix("```") {
                in_code = true;
                lang = rest.trim().to_string();
                code_lines.clear();
                i += 1;
                continue;
            }
        } else if raw.trim_start().starts_with("```") {
            let code = code_lines.join("\n");
            render_code_block(ui, t, &lang, &code, base_id + block_idx);
            block_idx += 1;
            in_code = false;
            lang.clear();
            code_lines.clear();
            i += 1;
            continue;
        } else {
            code_lines.push(raw);
            i += 1;
            continue;
        }

        let trimmed = raw.trim_end();
        if trimmed.trim().is_empty() {
            ui.add_space(4.0);
            i += 1;
            continue;
        }
        if trimmed.starts_with("---") && trimmed.chars().all(|c| c == '-' || c == ' ') {
            hairline(ui, t);
            i += 1;
            continue;
        }

        let avail = ui.available_width().max(80.0);
        if let Some(rest) = trimmed.strip_prefix("### ") {
            let job = inline_job(rest, t, 15.0, t.text, avail, true);
            ui.add(egui::Label::new(job).selectable(true));
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            let job = inline_job(rest, t, 16.5, t.text, avail, true);
            ui.add(egui::Label::new(job).selectable(true));
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            let job = inline_job(rest, t, 18.5, t.text, avail, true);
            ui.add(egui::Label::new(job).selectable(true));
        } else if trimmed.starts_with("> ") {
            let rest = &trimmed[2..];
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                let (bar, _) = ui.allocate_exact_size(vec2(3.0, 18.0), Sense::hover());
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(2), t.border_strong);
                let job = inline_job(rest, t, 14.0, t.text2, avail - 24.0, false);
                ui.add(egui::Label::new(job).selectable(true));
            });
        } else if let Some(_rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let avail = ui.available_width().max(80.0);
            let content = &trimmed[2..];
            let mut full = LayoutJob::default();
            full.wrap.max_width = (avail - 18.0).max(32.0);
            full.append("  •  ", 0.0, fmt(font_regular(14.5), t.text2));
            push_inline(&mut full, content, t, 14.5, t.text);
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                ui.add(egui::Label::new(full).selectable(true));
            });
        } else {
            let job = inline_job(trimmed, t, 14.5, t.text, avail, false);
            ui.add(egui::Label::new(job).selectable(true));
        }
        i += 1;
    }
    if in_code {
        let code = code_lines.join("\n");
        render_code_block(ui, t, &lang, &code, base_id + block_idx);
    }
}

fn render_code_block(ui: &mut Ui, t: &Theme, lang: &str, code: &str, id: usize) {
    Frame::new()
        .fill(t.code_bg)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let label = if lang.trim().is_empty() {
                    "code block".to_string()
                } else {
                    lang.trim().to_string()
                };
                ui.label(RichText::new(label).font(font_mono(11.5)).color(t.text2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let resp = icon_button(ui, t, Icon::Copy, 24.0, Some(t.text2))
                        .on_hover_text("Copy code");
                    if resp.clicked() {
                        ui.ctx().copy_text(code.to_owned());
                    }
                });
            });
            ui.add_space(2.0);
            ScrollArea::horizontal()
                .id_salt(("harness-code", id))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut job =
                        LayoutJob::single_section(code.to_owned(), fmt(font_mono(12.5), t.text));
                    job.wrap.max_width = f32::INFINITY;
                    ui.add(
                        egui::Label::new(job)
                            .selectable(true)
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
        });
}

fn inline_job(
    text: &str,
    t: &Theme,
    size: f32,
    color: Color32,
    max_width: f32,
    bold: bool,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(32.0);
    if bold {
        push_inline_bold(&mut job, text, t, size, color);
    } else {
        push_inline(&mut job, text, t, size, color);
    }
    job
}

fn push_inline_bold(job: &mut LayoutJob, text: &str, t: &Theme, size: f32, color: Color32) {
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(pos) = rest.find('`') {
            if pos > 0 {
                job.append(&rest[..pos], 0.0, fmt(font_bold(size), color));
            }
            if let Some(end) = rest[pos + 1..].find('`') {
                let mut f = fmt(font_mono(size - 1.0), t.text);
                f.background = t.code_bg;
                job.append(&rest[pos + 1..pos + 1 + end], 2.0, f);
                rest = &rest[pos + 2 + end..];
                continue;
            }
        }
        job.append(rest, 0.0, fmt(font_bold(size), color));
        break;
    }
}

fn push_inline(job: &mut LayoutJob, text: &str, t: &Theme, size: f32, color: Color32) {
    let mut rest = text;
    while !rest.is_empty() {
        let bold = rest.find("**");
        let code = rest.find('`');
        let link = rest.find('[');
        let cands = [
            (bold.unwrap_or(usize::MAX), 0u8),
            (code.unwrap_or(usize::MAX), 1u8),
            (link.unwrap_or(usize::MAX), 2u8),
        ];
        let (pos, kind) = cands
            .into_iter()
            .min_by_key(|(p, _)| *p)
            .unwrap_or((usize::MAX, 0));
        if pos == usize::MAX {
            job.append(rest, 0.0, fmt(font_regular(size), color));
            break;
        }
        if pos > 0 {
            job.append(&rest[..pos], 0.0, fmt(font_regular(size), color));
            rest = &rest[pos..];
            continue;
        }
        match kind {
            0 => {
                if let Some(end) = rest[2..].find("**") {
                    job.append(&rest[2..2 + end], 0.0, fmt(font_bold(size), color));
                    rest = &rest[2 + end + 2..];
                } else {
                    job.append("**", 0.0, fmt(font_regular(size), color));
                    rest = &rest[2..];
                }
            }
            1 => {
                if let Some(end) = rest[1..].find('`') {
                    let mut f = fmt(font_mono(size - 1.0), t.text);
                    f.background = t.code_bg;
                    job.append(&rest[1..1 + end], 2.0, f);
                    rest = &rest[1 + end + 1..];
                } else {
                    job.append("`", 0.0, fmt(font_regular(size), color));
                    rest = &rest[1..];
                }
            }
            _ => {
                let mut handled = false;
                if let Some(close) = rest[1..].find(']') {
                    let label_end = 1 + close;
                    if rest[label_end + 1..].starts_with('(') {
                        if let Some(url_end) = rest[label_end + 2..].find(')') {
                            let label = &rest[1..label_end];
                            let mut f = fmt(font_regular(size), t.accent);
                            f.underline = Stroke::new(1.0, t.accent);
                            job.append(label, 0.0, f);
                            rest = &rest[label_end + 2 + url_end + 1..];
                            handled = true;
                        }
                    }
                }
                if !handled {
                    job.append("[", 0.0, fmt(font_regular(size), color));
                    rest = &rest[1..];
                }
            }
        }
    }
}

/// Measure helper used for layout estimates.
pub fn measure(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

pub fn elided_galley(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    layout_elided(ui, text, font, color, max_width)
}
