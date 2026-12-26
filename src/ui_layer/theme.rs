//! Ann Harness design tokens, fonts, vector icons and custom-painted Ann logo.
#![allow(dead_code)]

use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Galley,
    Painter, Pos2, Rect, Stroke, StrokeKind, Ui,
};
use egui::epaint::Shape;
use egui::text::{LayoutJob, TextWrapping};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::System => "system",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Palette and metrics used by the Ann Harness desktop design system.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color32,
    pub sidebar: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub text_disabled: Color32,
    pub row_hover: Color32,
    pub row_selected: Color32,
    pub card: Color32,
    pub card_soft: Color32,
    pub bubble: Color32,
    pub composer: Color32,
    pub composer_border: Color32,
    pub code_bg: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub btn_primary_bg: Color32,
    pub btn_primary_fg: Color32,
    pub btn_primary_hover: Color32,
    pub btn_secondary_bg: Color32,
    pub toggle_on: Color32,
    pub toggle_off: Color32,
    pub toggle_knob_on: Color32,
    pub toggle_knob_off: Color32,
    pub seg_track: Color32,
    pub seg_selected: Color32,
    pub seg_border: Color32,
    pub input_bg: Color32,
    pub warn: Color32,
    pub ok: Color32,
    pub danger: Color32,
    pub popup_bg: Color32,
    pub backdrop: Color32,
    pub shadow: egui::Shadow,
    pub overlay_shadow: egui::Shadow,
    pub tile_bg: Color32,
    pub badge_bg: Color32,
    pub badge_fg: Color32,
    pub hero_pill_bg: Color32,
    pub hero_pill_fg: Color32,
}

impl Theme {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                bg: Color32::from_rgb(0x15, 0x15, 0x17),
                sidebar: Color32::from_rgb(0x1b, 0x1b, 0x1c),
                border: rgba(255, 255, 255, 18),
                border_strong: rgba(255, 255, 255, 36),
                text: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                text2: Color32::from_rgb(0xcf, 0xd3, 0xd6),
                text3: Color32::from_rgb(0x98, 0x9c, 0xa1),
                text_disabled: Color32::from_rgb(0x62, 0x65, 0x6a),
                row_hover: rgba(255, 255, 255, 18),
                row_selected: Color32::from_rgb(0x2c, 0x2c, 0x2d),
                card: Color32::from_rgb(0x1b, 0x1b, 0x1c),
                card_soft: Color32::from_rgb(0x23, 0x23, 0x24),
                bubble: Color32::from_rgb(0x2c, 0x2c, 0x2e),
                composer: Color32::from_rgb(0x2c, 0x2c, 0x2e),
                composer_border: rgba(255, 255, 255, 30),
                code_bg: Color32::from_rgb(0x1b, 0x1b, 0x1c),
                accent: Color32::from_rgb(0x4d, 0x93, 0xf8),
                accent_soft: Color32::from_rgb(0x21, 0x2f, 0x4a),
                accent_text: Color32::from_rgb(0x8d, 0xb9, 0xff),
                btn_primary_bg: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                btn_primary_fg: Color32::from_rgb(0x0f, 0x11, 0x15),
                btn_primary_hover: Color32::from_rgb(0xe3, 0xe5, 0xe8),
                btn_secondary_bg: Color32::from_rgb(0x23, 0x23, 0x24),
                toggle_on: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                toggle_off: Color32::from_rgb(0x3a, 0x3a, 0x3d),
                toggle_knob_on: Color32::from_rgb(0x15, 0x15, 0x17),
                toggle_knob_off: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                seg_track: Color32::from_rgb(0x23, 0x23, 0x25),
                seg_selected: Color32::from_rgb(0x35, 0x35, 0x37),
                seg_border: rgba(255, 255, 255, 34),
                input_bg: Color32::from_rgb(0x1f, 0x1f, 0x21),
                warn: Color32::from_rgb(0xe6, 0xa2, 0x3c),
                ok: Color32::from_rgb(0x4c, 0xc3, 0x8a),
                danger: Color32::from_rgb(0xf0, 0x71, 0x71),
                popup_bg: Color32::from_rgb(0x23, 0x23, 0x24),
                backdrop: rgba(0, 0, 0, 130),
                shadow: egui::Shadow {
                    offset: [0, 6],
                    blur: 24,
                    spread: 0,
                    color: rgba(0, 0, 0, 90),
                },
                overlay_shadow: egui::Shadow {
                    offset: [0, 12],
                    blur: 36,
                    spread: 0,
                    color: rgba(0, 0, 0, 140),
                },
                tile_bg: Color32::from_rgb(0x1b, 0x1b, 0x1c),
                badge_bg: Color32::from_rgb(0x35, 0x36, 0x38),
                badge_fg: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                hero_pill_bg: Color32::from_rgb(0x21, 0x2f, 0x4a),
                hero_pill_fg: Color32::from_rgb(0x8d, 0xb9, 0xff),
            }
        } else {
            Self {
                dark: false,
                bg: Color32::WHITE,
                sidebar: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                border: rgba(0, 0, 0, 17),
                border_strong: Color32::from_rgb(0xe1, 0xe3, 0xe6),
                text: Color32::from_rgb(0x0f, 0x11, 0x15),
                text2: Color32::from_rgb(0x61, 0x66, 0x6b),
                text3: Color32::from_rgb(0x8b, 0x8f, 0x96),
                text_disabled: Color32::from_rgb(0xb4, 0xb7, 0xbc),
                row_hover: Color32::from_rgb(0xf1, 0xf2, 0xf4),
                row_selected: Color32::from_rgb(0xec, 0xee, 0xf0),
                card: Color32::WHITE,
                card_soft: Color32::from_rgb(0xf9, 0xfa, 0xfb),
                bubble: Color32::from_rgb(0xed, 0xf3, 0xfe),
                composer: Color32::WHITE,
                composer_border: Color32::from_rgb(0xe4, 0xe6, 0xe9),
                code_bg: Color32::from_rgb(0xf7, 0xf8, 0xfa),
                accent: Color32::from_rgb(0x41, 0x76, 0xe6),
                accent_soft: Color32::from_rgb(0xe8, 0xf0, 0xfe),
                accent_text: Color32::from_rgb(0x3b, 0x6f, 0xd8),
                btn_primary_bg: Color32::from_rgb(0x0f, 0x11, 0x15),
                btn_primary_fg: Color32::WHITE,
                btn_primary_hover: Color32::from_rgb(0x2a, 0x2c, 0x31),
                btn_secondary_bg: Color32::WHITE,
                toggle_on: Color32::from_rgb(0x0f, 0x11, 0x15),
                toggle_off: Color32::from_rgb(0xdc, 0xde, 0xe2),
                toggle_knob_on: Color32::WHITE,
                toggle_knob_off: Color32::WHITE,
                seg_track: Color32::from_rgb(0xf1, 0xf2, 0xf4),
                seg_selected: Color32::WHITE,
                seg_border: rgba(0, 0, 0, 22),
                input_bg: Color32::WHITE,
                warn: Color32::from_rgb(0xc2, 0x76, 0x0a),
                ok: Color32::from_rgb(0x18, 0x92, 0x64),
                danger: Color32::from_rgb(0xd6, 0x45, 0x45),
                popup_bg: Color32::WHITE,
                backdrop: rgba(0, 0, 0, 82),
                shadow: egui::Shadow {
                    offset: [0, 4],
                    blur: 18,
                    spread: 0,
                    color: rgba(0, 0, 0, 16),
                },
                overlay_shadow: egui::Shadow {
                    offset: [0, 10],
                    blur: 32,
                    spread: 0,
                    color: rgba(0, 0, 0, 46),
                },
                tile_bg: Color32::WHITE,
                badge_bg: Color32::from_rgb(0x0f, 0x11, 0x15),
                badge_fg: Color32::WHITE,
                hero_pill_bg: Color32::from_rgb(0xe6, 0xee, 0xfd),
                hero_pill_fg: Color32::from_rgb(0x3b, 0x6f, 0xd8),
            }
        }
    }
}

/// Resolve the requested theme mode to a concrete light/dark choice.
pub fn resolve_dark(ctx: &egui::Context, mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => match ctx.system_theme() {
            Some(egui::Theme::Dark) => true,
            Some(egui::Theme::Light) => false,
            None => ctx.theme() == egui::Theme::Dark,
        },
    }
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

const FAMILY_BOLD: &str = "harness-bold";
const FAMILY_MEDIUM: &str = "harness-medium";

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MEDIUM.into()))
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn load_first(candidates: &[&str]) -> Option<Vec<u8>> {
    candidates.iter().find_map(|p| std::fs::read(p).ok())
}

/// Register system UI fonts (Noto Sans / DejaVu Sans Mono when available) so
/// the egui app matches the Harness typography, with egui's bundled fonts as
/// fallbacks everywhere else.
pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular = load_first(&[
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/lato/Lato-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]);
    let bold = load_first(&[
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/truetype/lato/Lato-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ]);
    let mono = load_first(&[
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ]);
    let medium = load_first(&[
        "/usr/share/fonts/truetype/lato/Lato-Medium.ttf",
        "/usr/share/fonts/truetype/lato/Lato-Semibold.ttf",
    ]);

    let mut prop: Vec<String> = Vec::new();
    let mut bold_family: Vec<String> = Vec::new();
    let mut medium_family: Vec<String> = Vec::new();
    let mut mono_family: Vec<String> = Vec::new();

    if let Some(bytes) = regular {
        fonts.font_data.insert(
            "harness-sans".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        prop.push("harness-sans".to_owned());
    } else {
        prop.push("Ubuntu-Light".to_owned());
    }
    if let Some(bytes) = bold {
        fonts.font_data.insert(
            "harness-sans-bold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        bold_family.push("harness-sans-bold".to_owned());
    } else {
        bold_family.extend(prop.iter().cloned());
    }
    if let Some(bytes) = medium {
        fonts.font_data.insert(
            "harness-sans-medium".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        medium_family.push("harness-sans-medium".to_owned());
    } else {
        medium_family.extend(prop.iter().cloned());
        medium_family.push("harness-sans-bold".to_owned());
    }
    if let Some(bytes) = mono {
        fonts.font_data.insert(
            "harness-mono".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        mono_family.push("harness-mono".to_owned());
    } else {
        mono_family.push("Hack".to_owned());
    }

    for fallback in [
        "NotoEmoji-Regular",
        "emoji-icon-font",
        "Ubuntu-Light",
        "Hack",
    ] {
        if !prop.iter().any(|f| f == fallback) {
            prop.push(fallback.to_owned());
        }
        if !bold_family.iter().any(|f| f == fallback) {
            bold_family.push(fallback.to_owned());
        }
        if !medium_family.iter().any(|f| f == fallback) {
            medium_family.push(fallback.to_owned());
        }
        if !mono_family.iter().any(|f| f == fallback) {
            mono_family.push(fallback.to_owned());
        }
    }

    fonts.families.insert(FontFamily::Proportional, prop);
    fonts.families.insert(FontFamily::Monospace, mono_family);
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_BOLD.into()), bold_family);
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_MEDIUM.into()), medium_family);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Body, font_regular(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, font_regular(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, font_regular(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, font_bold(22.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, font_mono(13.0));
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 6.0);
        style.animation_time = 0.1;
    });
}

/// Push Harness colors into egui's `Visuals` so stock widgets (text edits,
/// scroll areas, combo menus, checkboxes) blend into the clone.
pub fn apply_visuals(ctx: &egui::Context, dark: bool) {
    let t = Theme::new(dark);
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.override_text_color = Some(t.text);
    v.weak_text_color = Some(t.text2);
    v.panel_fill = t.bg;
    v.window_fill = t.popup_bg;
    v.window_stroke = Stroke::new(1.0, t.border_strong);
    v.window_corner_radius = CornerRadius::same(16);
    v.window_shadow = t.overlay_shadow;
    v.popup_shadow = t.overlay_shadow;
    v.menu_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = t.input_bg;
    v.text_edit_bg_color = Some(t.input_bg);
    v.faint_bg_color = t.card_soft;
    v.code_bg_color = t.code_bg;
    v.hyperlink_color = t.accent;
    v.selection.bg_fill = t.accent_soft;
    v.selection.stroke = Stroke::new(1.0, t.accent);
    v.warn_fg_color = t.warn;
    v.error_fg_color = t.danger;
    v.text_cursor.stroke = Stroke::new(1.5, t.accent);

    v.widgets.noninteractive.bg_fill = t.card_soft;
    v.widgets.noninteractive.weak_bg_fill = t.card_soft;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    v.widgets.inactive.bg_fill = t.input_bg;
    v.widgets.inactive.weak_bg_fill = t.card_soft;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, t.border_strong);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, t.text);
    v.widgets.inactive.corner_radius = CornerRadius::same(8);

    v.widgets.hovered.bg_fill = t.row_hover;
    v.widgets.hovered.weak_bg_fill = t.row_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.border_strong);
    v.widgets.hovered.fg_stroke = Stroke::new(1.2, t.text);
    v.widgets.hovered.corner_radius = CornerRadius::same(8);

    v.widgets.active.bg_fill = t.row_selected;
    v.widgets.active.weak_bg_fill = t.row_selected;
    v.widgets.active.bg_stroke = Stroke::new(1.0, t.border_strong);
    v.widgets.active.fg_stroke = Stroke::new(1.4, t.text);
    v.widgets.active.corner_radius = CornerRadius::same(8);

    v.widgets.open.bg_fill = t.row_hover;
    v.widgets.open.weak_bg_fill = t.row_hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0, t.border_strong);
    v.widgets.open.fg_stroke = Stroke::new(1.0, t.text);
    v.widgets.open.corner_radius = CornerRadius::same(8);

    ctx.set_visuals(v);
}

// ---------------------------------------------------------------------------
// Ann Harness logo mark (geometric A + laptop + orange connector)
// ---------------------------------------------------------------------------

pub const ANN_ORANGE: Color32 = Color32::from_rgb(0xff, 0x5a, 0x1f);

/// Paint the Ann Harness vector mark fitted into `rect`. `fg` is the primary
/// navy/foreground color, `accent` the connector orange, and `bg` the surface
/// color used for the laptop/connector knock-outs.
pub fn paint_ann_logo(p: &Painter, rect: Rect, fg: Color32, accent: Color32, bg: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 2.0 {
        return;
    }
    let o = rect.center() - vec2(s / 2.0, s / 2.0);
    let pt = |x: f32, y: f32| pos2(o.x + x * s / 16.0, o.y + y * s / 16.0);
    let thick = (s * 0.092).max(1.8);
    let st = Stroke::new(thick, fg);
    // Geometric "A" legs.
    p.line_segment([pt(8.0, 1.5), pt(2.15, 14.45)], st);
    p.line_segment([pt(8.0, 1.5), pt(13.85, 14.45)], st);
    // Inner arm hints leading toward the connector crossbar.
    p.line_segment(
        [pt(4.55, 9.15), pt(6.25, 9.95)],
        Stroke::new(thick * 0.78, fg),
    );
    p.line_segment(
        [pt(11.45, 9.15), pt(9.75, 9.95)],
        Stroke::new(thick * 0.78, fg),
    );
    // Laptop screen (knocked out of the A interior).
    let rr_screen = CornerRadius::same((s * 0.075).round().max(2.0) as u8);
    let screen = Rect::from_min_max(pt(5.15, 4.55), pt(10.85, 8.45));
    p.rect_filled(screen.expand(s * 0.055), rr_screen, bg);
    p.rect_stroke(
        screen,
        rr_screen,
        Stroke::new((s * 0.037).max(1.0), fg),
        StrokeKind::Inside,
    );
    // Laptop base and notch.
    let base = Rect::from_min_max(pt(4.25, 8.85), pt(11.75, 10.25));
    p.rect_filled(
        base.expand(s * 0.04),
        CornerRadius::same((s * 0.05).round().max(2.0) as u8),
        bg,
    );
    let base_pts = vec![
        pt(5.05, 8.8),
        pt(10.95, 8.8),
        pt(12.15, 10.25),
        pt(3.85, 10.25),
    ];
    p.add(Shape::convex_polygon(base_pts, fg, Stroke::NONE));
    let notch = Rect::from_min_max(pt(7.05, 9.85), pt(8.95, 10.25));
    p.rect_filled(notch, CornerRadius::same(1), bg);
    // Orange connector link at the crossbar.
    let con = Rect::from_center_size(pt(8.0, 11.35), vec2(s * 0.30, s * 0.155));
    let rr_con = CornerRadius::same((s * 0.08).round().max(2.0) as u8);
    p.rect_filled(con.expand(s * 0.045), rr_con, bg);
    p.rect_filled(con, rr_con, accent);
    // Connector bracket cut-outs.
    let notch_w = (s * 0.04).max(1.2);
    let notch_h = s * 0.105;
    p.rect_filled(
        Rect::from_center_size(pt(6.72, 11.35), vec2(notch_w, notch_h)),
        CornerRadius::same(1),
        bg,
    );
    p.rect_filled(
        Rect::from_center_size(pt(9.28, 11.35), vec2(notch_w, notch_h)),
        CornerRadius::same(1),
        bg,
    );
    // Center bridge cut-out (leaves an H-like link similar to the reference mark).
    p.rect_filled(
        Rect::from_center_size(pt(8.0, 11.35), vec2(notch_w * 1.5, notch_h * 0.34)),
        CornerRadius::same(1),
        bg,
    );
}

// ---------------------------------------------------------------------------
// Text layout helpers
// ---------------------------------------------------------------------------

/// Single-line text truncated with an ellipsis to `max_width`.
pub fn layout_elided(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping {
        max_width: max_width.max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|f| f.layout_job(job))
}

/// Wrapped text layout with an optional row cap.
pub fn layout_wrapped(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_width.max(16.0));
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = max_rows == 1;
    job.wrap.overflow_character = Some('…');
    ui.fonts(|f| f.layout_job(job))
}

/// Paint an elided single line inside `rect` (left aligned, vertically
/// centered) and return the width actually used.
pub fn paint_elided(
    p: &Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    ctx: &egui::Context,
) -> f32 {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping {
        max_width: rect.width().max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ctx.fonts(|f| f.layout_job(job));
    let w = galley.size().x;
    let pos = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    p.galley(pos, galley, color);
    w
}

// ---------------------------------------------------------------------------
// Icons (16x16 design grid, custom painted to mirror the Harness icon set)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    Plus,
    PlusCircle,
    Plugins,
    Clock,
    Branch,
    GridDots,
    Search,
    Sliders,
    Folder,
    FolderPlus,
    ChevronDown,
    ChevronRight,
    Ellipsis,
    ArrowUp,
    Copy,
    Check,
    Alert,
    Refresh,
    X,
    Gear,
    Sparkle,
    Sun,
    Moon,
    Monitor,
    Play,
    Trash,
    Info,
    Book,
    Layers,
    Code,
    Globe,
    Wrench,
    Stop,
    Puzzle,
    Message,
    Pin,
    Cowork,
    Project,
    Design,
    Work,
}

fn arc_points(center: Pos2, rx: f32, ry: f32, a0: f32, a1: f32, n: usize) -> Vec<Pos2> {
    let mut out = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let a = a0 + (a1 - a0) * t;
        out.push(pos2(center.x + rx * a.cos(), center.y + ry * a.sin()));
    }
    out
}

pub fn paint_icon(p: &Painter, rect: Rect, icon: Icon, color: Color32, sw: f32) {
    let s = rect.width().min(rect.height());
    let o = rect.center() - egui::Vec2::splat(s / 2.0);
    let pt = |x: f32, y: f32| pos2(o.x + x * s / 16.0, o.y + y * s / 16.0);
    let st = Stroke::new(sw, color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([pt(a.0, a.1), pt(b.0, b.1)], st);
    };
    let rr = |r: u8| CornerRadius::same(((r as f32) * s / 16.0).round().max(1.0) as u8);
    let dot = |x: f32, y: f32, r: f32| {
        p.circle_filled(pt(x, y), r * s / 16.0, color);
    };
    match icon {
        Icon::Sidebar => {
            let r = Rect::from_min_max(pt(2.0, 3.0), pt(14.0, 13.0));
            p.rect_stroke(r, rr(2), st, StrokeKind::Inside);
            line((6.0, 3.0), (6.0, 13.0));
        }
        Icon::Plus => {
            line((8.0, 3.4), (8.0, 12.6));
            line((3.4, 8.0), (12.6, 8.0));
        }
        Icon::PlusCircle => {
            p.circle_stroke(pt(8.0, 8.0), 5.6 * s / 16.0, st);
            line((8.0, 5.2), (8.0, 10.8));
            line((5.2, 8.0), (10.8, 8.0));
        }
        Icon::Plugins => {
            for (x, y) in [(8.0, 4.2), (4.4, 8.4), (11.6, 8.4), (8.0, 12.4)] {
                p.circle_stroke(pt(x, y), 2.35 * s / 16.0, st);
            }
        }
        Icon::Clock => {
            p.circle_stroke(pt(8.0, 8.0), 5.5 * s / 16.0, st);
            line((8.0, 4.8), (8.0, 8.0));
            line((8.0, 8.0), (10.4, 9.4));
        }
        Icon::Branch => {
            p.circle_stroke(pt(4.6, 4.0), 1.7 * s / 16.0, st);
            p.circle_stroke(pt(11.4, 4.0), 1.7 * s / 16.0, st);
            p.circle_stroke(pt(4.6, 12.0), 1.7 * s / 16.0, st);
            line((4.6, 5.7), (4.6, 10.3));
            line((11.4, 5.7), (11.4, 8.2));
            line((11.4, 8.2), (10.3, 10.3));
            line((10.3, 10.3), (6.3, 11.5));
        }
        Icon::GridDots => {
            for (x, y) in [(4.4, 4.4), (11.6, 4.4), (4.4, 11.6), (11.6, 11.6)] {
                p.circle_filled(pt(x, y), 1.55 * s / 16.0, color);
            }
        }
        Icon::Search => {
            p.circle_stroke(pt(7.0, 7.0), 4.3 * s / 16.0, st);
            line((10.2, 10.2), (13.4, 13.4));
        }
        Icon::Sliders => {
            line((2.6, 4.8), (13.4, 4.8));
            line((2.6, 11.2), (13.4, 11.2));
            line((5.8, 3.0), (5.8, 6.6));
            line((10.2, 9.4), (10.2, 13.0));
        }
        Icon::Folder => {
            let pts = vec![
                pt(2.4, 12.6),
                pt(2.4, 4.0),
                pt(6.5, 4.0),
                pt(8.0, 5.7),
                pt(13.6, 5.7),
                pt(13.6, 12.6),
                pt(2.4, 12.6),
            ];
            p.add(Shape::line(pts, st));
        }
        Icon::FolderPlus => {
            let pts = vec![
                pt(2.4, 12.6),
                pt(2.4, 4.0),
                pt(6.0, 4.0),
                pt(7.4, 5.7),
                pt(13.6, 5.7),
                pt(13.6, 12.6),
                pt(2.4, 12.6),
            ];
            p.add(Shape::line(pts, st));
            line((8.0, 7.4), (8.0, 11.0));
            line((6.2, 9.2), (9.8, 9.2));
        }
        Icon::ChevronDown => {
            line((4.2, 6.2), (8.0, 10.0));
            line((8.0, 10.0), (11.8, 6.2));
        }
        Icon::ChevronRight => {
            line((6.2, 4.2), (10.0, 8.0));
            line((10.0, 8.0), (6.2, 11.8));
        }
        Icon::Ellipsis => {
            dot(4.0, 8.0, 1.25);
            dot(8.0, 8.0, 1.25);
            dot(12.0, 8.0, 1.25);
        }
        Icon::ArrowUp => {
            line((8.0, 13.0), (8.0, 3.6));
            line((4.2, 7.4), (8.0, 3.6));
            line((11.8, 7.4), (8.0, 3.6));
        }
        Icon::Copy => {
            p.rect_stroke(
                Rect::from_min_max(pt(5.6, 5.6), pt(13.4, 13.4)),
                rr(2),
                st,
                StrokeKind::Inside,
            );
            let pts = vec![pt(10.8, 3.0), pt(3.6, 3.0), pt(2.8, 3.8), pt(2.8, 10.8)];
            p.add(Shape::line(pts, st));
        }
        Icon::Check => {
            line((3.2, 8.6), (6.6, 12.0));
            line((6.6, 12.0), (12.8, 4.4));
        }
        Icon::Alert => {
            let pts = vec![pt(8.0, 2.6), pt(14.0, 13.2), pt(2.0, 13.2), pt(8.0, 2.6)];
            p.add(Shape::line(pts, st));
            line((8.0, 6.4), (8.0, 9.7));
            dot(8.0, 11.5, 0.85);
        }
        Icon::Refresh => {
            let c = pt(8.0, 8.0);
            let r = 5.0 * s / 16.0;
            let pts = arc_points(c, r, r, -0.9, -0.9 + std::f32::consts::TAU * 0.82, 22);
            p.add(Shape::line(pts, st));
            // arrow head at the open end
            line((12.5, 2.6), (12.5, 6.0));
            line((9.2, 5.4), (12.5, 6.0));
        }
        Icon::X => {
            line((4.2, 4.2), (11.8, 11.8));
            line((11.8, 4.2), (4.2, 11.8));
        }
        Icon::Gear => {
            let c = pt(8.0, 8.0);
            p.circle_stroke(c, 2.1 * s / 16.0, st);
            p.circle_stroke(c, 3.6 * s / 16.0, st);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let r0 = 4.4 * s / 16.0;
                let r1 = 5.9 * s / 16.0;
                p.line_segment(
                    [
                        pos2(c.x + r0 * a.cos(), c.y + r0 * a.sin()),
                        pos2(c.x + r1 * a.cos(), c.y + r1 * a.sin()),
                    ],
                    Stroke::new(sw * 1.5, color),
                );
            }
        }
        Icon::Sparkle => {
            let pts = vec![
                pt(8.0, 1.8),
                pt(9.4, 6.6),
                pt(14.2, 8.0),
                pt(9.4, 9.4),
                pt(8.0, 14.2),
                pt(6.6, 9.4),
                pt(1.8, 8.0),
                pt(6.6, 6.6),
            ];
            p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Sun => {
            let c = pt(8.0, 8.0);
            p.circle_stroke(c, 2.6 * s / 16.0, st);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let r0 = 4.4 * s / 16.0;
                let r1 = 5.9 * s / 16.0;
                p.line_segment(
                    [
                        pos2(c.x + r0 * a.cos(), c.y + r0 * a.sin()),
                        pos2(c.x + r1 * a.cos(), c.y + r1 * a.sin()),
                    ],
                    st,
                );
            }
        }
        Icon::Moon => {
            let c = pt(8.0, 8.0);
            let r = 5.4 * s / 16.0;
            let outer = arc_points(c, r, r, 0.75, std::f32::consts::TAU - 0.5, 24);
            let inner = arc_points(
                pos2(c.x + 3.0 * s / 16.0, c.y - 0.6 * s / 16.0),
                r * 0.86,
                r * 0.86,
                std::f32::consts::TAU - 1.0,
                0.6,
                18,
            );
            let mut pts = outer;
            pts.extend(inner);
            p.add(Shape::line(pts, st));
        }
        Icon::Monitor => {
            p.rect_stroke(
                Rect::from_min_max(pt(2.2, 3.0), pt(13.8, 11.0)),
                rr(2),
                st,
                StrokeKind::Inside,
            );
            line((8.0, 11.0), (8.0, 13.6));
            line((5.2, 13.6), (10.8, 13.6));
        }
        Icon::Play => {
            let pts = vec![pt(4.8, 3.0), pt(12.8, 8.0), pt(4.8, 13.0)];
            p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Trash => {
            line((2.8, 4.4), (13.2, 4.4));
            line((6.2, 4.4), (6.2, 2.8));
            line((6.2, 2.8), (9.8, 2.8));
            line((9.8, 2.8), (9.8, 4.4));
            let pts = vec![pt(4.4, 4.4), pt(5.1, 13.6), pt(10.9, 13.6), pt(11.6, 4.4)];
            p.add(Shape::line(pts, st));
            line((6.8, 7.0), (6.8, 11.2));
            line((9.2, 7.0), (9.2, 11.2));
        }
        Icon::Info => {
            p.circle_stroke(pt(8.0, 8.0), 5.6 * s / 16.0, st);
            line((8.0, 7.3), (8.0, 11.2));
            dot(8.0, 5.1, 0.85);
        }
        Icon::Book => {
            p.rect_stroke(
                Rect::from_min_max(pt(2.8, 2.8), pt(13.2, 13.2)),
                rr(2),
                st,
                StrokeKind::Inside,
            );
            line((6.2, 2.8), (6.2, 13.2));
        }
        Icon::Layers => {
            line((8.0, 2.8), (13.6, 5.8));
            line((13.6, 5.8), (8.0, 8.8));
            line((8.0, 8.8), (2.4, 5.8));
            line((2.4, 5.8), (8.0, 2.8));
            line((2.6, 8.6), (8.0, 11.5));
            line((8.0, 11.5), (13.4, 8.6));
            line((2.6, 11.2), (8.0, 14.0));
            line((8.0, 14.0), (13.4, 11.2));
        }
        Icon::Code => {
            line((5.6, 4.4), (2.0, 8.0));
            line((2.0, 8.0), (5.6, 11.6));
            line((10.4, 4.4), (14.0, 8.0));
            line((14.0, 8.0), (10.4, 11.6));
            line((9.2, 3.2), (6.8, 12.8));
        }
        Icon::Globe => {
            let c = pt(8.0, 8.0);
            p.circle_stroke(c, 5.6 * s / 16.0, st);
            line((2.5, 8.0), (13.5, 8.0));
            let ellipse = arc_points(
                c,
                2.5 * s / 16.0,
                5.6 * s / 16.0,
                0.0,
                std::f32::consts::TAU,
                24,
            );
            p.add(Shape::line(ellipse, st));
        }
        Icon::Wrench => {
            let pts = vec![
                pt(8.0, 2.2),
                pt(9.6, 6.4),
                pt(13.8, 8.0),
                pt(9.6, 9.6),
                pt(8.0, 13.8),
                pt(6.4, 9.6),
                pt(2.2, 8.0),
                pt(6.4, 6.4),
            ];
            p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Stop => {
            p.rect_filled(
                Rect::from_min_max(pt(4.2, 4.2), pt(11.8, 11.8)),
                rr(2),
                color,
            );
        }
        Icon::Puzzle => {
            p.rect_stroke(
                Rect::from_min_max(pt(3.0, 3.0), pt(13.0, 13.0)),
                rr(3),
                st,
                StrokeKind::Inside,
            );
            p.circle_stroke(pt(8.0, 3.0), 1.9 * s / 16.0, st);
            p.circle_stroke(pt(13.0, 8.0), 1.9 * s / 16.0, st);
            p.circle_filled(pt(8.0, 8.0), 1.8 * s / 16.0, color);
        }
        Icon::Pin => {
            line((9.6, 2.8), (13.2, 6.4));
            line((8.0, 4.6), (11.4, 8.0));
            line((9.7, 6.3), (5.4, 10.6));
            line((5.4, 10.6), (3.2, 12.8));
            line((6.4, 6.4), (9.6, 9.6));
        }
        Icon::Message => {
            p.rect_stroke(
                Rect::from_min_max(pt(2.6, 3.2), pt(13.4, 11.4)),
                rr(3),
                st,
                StrokeKind::Inside,
            );
            line((5.6, 11.4), (4.4, 13.6));
            line((4.4, 13.6), (8.2, 11.4));
            line((5.2, 6.4), (10.8, 6.4));
            line((5.2, 8.6), (9.0, 8.6));
        }
        Icon::Cowork => {
            // Two linked people / hands: two heads and a connecting arc.
            p.circle_stroke(pt(4.8, 5.1), 1.9 * s / 16.0, st);
            p.circle_stroke(pt(11.2, 5.1), 1.9 * s / 16.0, st);
            let a = arc_points(
                pt(4.8, 12.0),
                3.8 * s / 16.0,
                3.2 * s / 16.0,
                std::f32::consts::PI * 1.08,
                std::f32::consts::PI * 1.92,
                12,
            );
            p.add(Shape::line(a, st));
            let b = arc_points(
                pt(11.2, 12.0),
                3.8 * s / 16.0,
                3.2 * s / 16.0,
                std::f32::consts::PI * 1.08,
                std::f32::consts::PI * 1.92,
                12,
            );
            p.add(Shape::line(b, st));
            line((6.8, 8.1), (9.2, 8.1));
        }
        Icon::Project => {
            // Folder with a tab and a small inner bar.
            let pts = vec![
                pt(2.0, 5.2),
                pt(2.0, 12.6),
                pt(14.0, 12.6),
                pt(14.0, 5.6),
                pt(7.8, 5.6),
                pt(6.8, 4.0),
                pt(2.0, 4.0),
            ];
            p.add(Shape::closed_line(pts, st));
            line((4.6, 8.1), (11.4, 8.1));
            line((4.6, 10.2), (9.4, 10.2));
        }
        Icon::Design => {
            // Pen nib + palette dot.
            line((3.0, 12.8), (5.2, 7.4));
            line((5.2, 7.4), (11.0, 2.4));
            line((11.0, 2.4), (13.6, 5.0));
            line((13.6, 5.0), (8.6, 10.8));
            line((8.6, 10.8), (3.0, 12.8));
            line((5.2, 7.4), (8.6, 10.8));
            dot(11.8, 4.0, 0.55);
        }
        Icon::Work => {
            // Three kanban columns.
            let cols = [(2.6, 5.2), (7.0, 8.2), (11.4, 5.0)];
            for (x, w) in cols {
                p.rect_stroke(
                    Rect::from_min_max(pt(x, 2.6), pt(x + 2.2, 13.4)),
                    rr(1),
                    st,
                    StrokeKind::Inside,
                );
                line((x + 0.45, 5.0), (x + 1.75, 5.0));
                line((x + 0.45, 7.0), (x + 1.75, 7.0));
                let _ = w;
            }
        }
    }
}

/// Paint a small circular icon badge (used by list rows).
pub fn paint_icon_circle(
    p: &Painter,
    center: Pos2,
    radius: f32,
    icon: Icon,
    fg: Color32,
    bg: Color32,
    sw: f32,
) {
    p.circle_filled(center, radius, bg);
    let r = Rect::from_center_size(center, egui::Vec2::splat(radius * 1.15));
    paint_icon(p, r, icon, fg, sw);
}

/// Multi-color icon tiles for the built-in plugin rows on the Plugins page.
pub fn paint_builtin_tile(p: &Painter, rect: Rect, kind: usize) {
    let c = rect.center();
    match kind {
        0 => {
            // Subagent: overlapping teal / blue rounded squares.
            let s = rect.width();
            let a = Rect::from_center_size(c + vec2(-s * 0.1, -s * 0.08), vec2(s * 0.28, s * 0.28));
            let b = Rect::from_center_size(c + vec2(s * 0.14, s * 0.14), vec2(s * 0.28, s * 0.28));
            p.rect_filled(
                a,
                CornerRadius::same(3),
                Color32::from_rgb(0x4c, 0xc9, 0xb0),
            );
            p.rect_filled(
                b,
                CornerRadius::same(3),
                Color32::from_rgb(0x58, 0x7c, 0xf5),
            );
        }
        1 => {
            // Web search: teal magnifier.
            let col = Color32::from_rgb(0x2e, 0xb7, 0xa8);
            let rr = Rect::from_center_size(c + vec2(-2.0, -2.0), vec2(20.0, 20.0));
            paint_icon(p, rr, Icon::Search, col, 2.2);
            p.line_segment(
                [c + vec2(2.0, 2.0), c + vec2(8.0, 8.0)],
                Stroke::new(2.6, col),
            );
        }
        2 => {
            // Agent loop: indigo gradient-ish diamond with a lens.
            let col = Color32::from_rgb(0x6d, 0x5c, 0xe7);
            let col2 = Color32::from_rgb(0x4f, 0x8d, 0xf7);
            let pts = vec![
                c + vec2(0.0, -11.0),
                c + vec2(10.0, 0.0),
                c + vec2(0.0, 11.0),
                c + vec2(-10.0, 0.0),
            ];
            p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
            p.circle_filled(c + vec2(1.5, 1.0), 4.2, col2);
        }
        _ => {
            // Shell: blue prompt glyph.
            let col = Color32::from_rgb(0x2f, 0x7d, 0xf6);
            p.line_segment(
                [c + vec2(-9.0, -6.0), c + vec2(-3.0, 0.0)],
                Stroke::new(2.4, col),
            );
            p.line_segment(
                [c + vec2(-3.0, 0.0), c + vec2(-9.0, 6.0)],
                Stroke::new(2.4, col),
            );
            p.line_segment(
                [c + vec2(0.5, 6.0), c + vec2(8.5, 6.0)],
                Stroke::new(2.4, col),
            );
        }
    }
}
