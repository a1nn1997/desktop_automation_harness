//! Harness Settings modal: centered sheet with left navigation (General, Models,
//! Agent presets, Remote connection) and grouped setting cards.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, CornerRadius, CursorIcon, Id, Layout, Margin, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};

use super::theme::*;
use super::widgets::*;
use super::*;

pub fn settings_modal(app: &mut IdeApp, ctx: &egui::Context, t: &Theme) {
    if !app.settings_open {
        return;
    }
    let screen = ctx.screen_rect();

    // ---- Backdrop ------------------------------------------------------------
    let mut dismiss = false;
    egui::Area::new(Id::new("harness-settings-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(screen, 0.0, t.backdrop);
            if resp.clicked() {
                dismiss = true;
            }
        });

    let modal_w = (screen.width() - 120.0).clamp(640.0, 920.0);
    let modal_h = (screen.height() - 110.0).clamp(460.0, 640.0);
    let origin = pos2(
        screen.center().x - modal_w / 2.0,
        screen.center().y - modal_h / 2.0,
    );

    egui::Area::new(Id::new("harness-settings-modal"))
        .order(egui::Order::Foreground)
        .fixed_pos(origin)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(t.popup_bg)
                .stroke(Stroke::new(1.0, t.border_strong))
                .corner_radius(CornerRadius::same(24))
                .shadow(t.overlay_shadow)
                .show(ui, |ui| {
                    let (outer, _) = ui.allocate_exact_size(vec2(modal_w, modal_h), Sense::hover());
                    let p = ui.painter().clone();
                    let nav_w = 196.0;

                    // ---- Left nav ------------------------------------------------
                    let nav_rect = Rect::from_min_size(outer.min, vec2(nav_w, modal_h));
                    let main_rect =
                        Rect::from_min_max(pos2(outer.left() + nav_w, outer.top()), outer.max);
                    p.line_segment(
                        [
                            pos2(main_rect.left(), outer.top() + 1.0),
                            pos2(main_rect.left(), outer.bottom() - 1.0),
                        ],
                        Stroke::new(1.0, t.border),
                    );

                    // Close button top-right.
                    let close_rect = Rect::from_center_size(
                        pos2(outer.right() - 28.0, outer.top() + 28.0),
                        vec2(30.0, 30.0),
                    );
                    let close_resp = ui
                        .interact(
                            close_rect,
                            Id::new("harness-settings-close"),
                            Sense::click(),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if close_resp.hovered() {
                        ui.painter()
                            .rect_filled(close_rect, CornerRadius::same(8), t.row_hover);
                    }
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(close_rect.center(), vec2(15.0, 15.0)),
                        Icon::X,
                        t.text2,
                        1.5,
                    );
                    if close_resp.clicked() {
                        dismiss = true;
                    }

                    let tabs: [(&str, SettingsTab, Icon); 4] = [
                        ("General", SettingsTab::General, Icon::Sliders),
                        ("Models", SettingsTab::Models, Icon::Sparkle),
                        ("Agent presets", SettingsTab::AgentPresets, Icon::Layers),
                        ("Remote connection", SettingsTab::Remote, Icon::Globe),
                    ];
                    p.text(
                        pos2(nav_rect.left() + 22.0, nav_rect.top() + 30.0),
                        Align2::LEFT_CENTER,
                        "Settings",
                        font_medium(16.0),
                        t.text,
                    );
                    let mut y = nav_rect.top() + 58.0;
                    for (label, tab, icon) in tabs.iter() {
                        let r = Rect::from_min_size(
                            pos2(nav_rect.left() + 10.0, y),
                            vec2(nav_w - 20.0, 36.0),
                        );
                        let resp = ui
                            .interact(r, Id::new(("harness-set-tab", *label)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let selected = app.settings_tab == *tab;
                        if selected {
                            ui.painter()
                                .rect_filled(r, CornerRadius::same(10), t.row_selected);
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(r, CornerRadius::same(10), t.row_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(r.left() + 20.0, r.center().y),
                                vec2(16.0, 16.0),
                            ),
                            *icon,
                            if selected { t.text } else { t.text2 },
                            1.45,
                        );
                        ui.painter().text(
                            pos2(r.left() + 38.0, r.center().y),
                            Align2::LEFT_CENTER,
                            *label,
                            if selected {
                                font_medium(13.5)
                            } else {
                                font_regular(13.5)
                            },
                            if selected { t.text } else { t.text2 },
                        );
                        if resp.clicked() {
                            app.settings_tab = *tab;
                        }
                        y += 40.0;
                    }
                    // Footer version info.
                    ui.painter().text(
                        pos2(nav_rect.left() + 22.0, nav_rect.bottom() - 24.0),
                        Align2::LEFT_CENTER,
                        format!("Ann Harness {}", env!("CARGO_PKG_VERSION")),
                        font_regular(11.5),
                        t.text3,
                    );

                    // ---- Right content ------------------------------------------
                    // Leave room for the close (X) button at the top-right.
                    let content = Rect::from_min_max(
                        pos2(main_rect.left() + 28.0, main_rect.top() + 24.0),
                        pos2(main_rect.right() - 60.0, main_rect.bottom() - 20.0),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(content)
                            .layout(Layout::top_down(Align::Min)),
                        |ui| {
                            ScrollArea::vertical()
                                .id_salt("harness-settings-scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(content.width());
                                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                    match app.settings_tab {
                                        SettingsTab::General => general_tab(app, ui, ctx, t),
                                        SettingsTab::Models => models_tab(app, ui, ctx, t),
                                        SettingsTab::AgentPresets => presets_tab(app, ui, t),
                                        SettingsTab::Remote => remote_tab(app, ui, ctx, t),
                                    }
                                    ui.add_space(12.0);
                                });
                        },
                    );
                });
        });

    if dismiss {
        app.settings_open = false;
    }
}

fn setting_card(ui: &mut Ui, t: &Theme, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(14)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(font_medium(14.5)).color(t.text));
            ui.add_space(2.0);
            add(ui);
        });
}

fn setting_row(ui: &mut Ui, t: &Theme, label: &str, hint: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(label).font(font_regular(13.5)).color(t.text));
            if !hint.is_empty() {
                ui.add_space(1.0);
                ui.label(RichText::new(hint).font(font_regular(11.5)).color(t.text3));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
        });
    });
}

fn appearance_tile(ui: &mut Ui, t: &Theme, label: &str, icon: Icon, selected: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(86.0, 62.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    let fill = if selected {
        t.accent_soft
    } else if resp.hovered() {
        t.row_hover
    } else {
        t.card_soft
    };
    p.rect_filled(rect, CornerRadius::same(10), fill);
    let stroke = if selected {
        Stroke::new(1.5, t.accent)
    } else {
        Stroke::new(1.0, t.border_strong)
    };
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
    paint_icon(
        p,
        Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), vec2(20.0, 20.0)),
        icon,
        if selected { t.accent_text } else { t.text2 },
        1.5,
    );
    p.text(
        pos2(rect.center().x, rect.top() + 46.0),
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

fn combo_setting(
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

fn input_setting(ui: &mut Ui, t: &Theme, label: &str, value: &mut String, hint: &str, width: f32) {
    ui.label(RichText::new(label).font(font_regular(12.0)).color(t.text2));
    ui.add_space(2.0);
    text_field(ui, t, value, hint, width);
    ui.add_space(6.0);
}

fn multiline_setting(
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

fn general_tab(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    ui.label(
        RichText::new("General")
            .font(font_medium(20.0))
            .color(t.text),
    );
    ui.add_space(6.0);

    let mut new_theme: Option<ThemeMode> = None;
    let mut new_font: Option<u8> = None;
    let mut language_change: Option<String> = None;
    let mut open_config = false;
    let mut copy_config = false;
    let mut new_perm: Option<String> = None;
    let mut new_details: Option<bool> = None;
    let mut new_collapse: Option<String> = None;

    setting_card(ui, t, "Preferences", |ui| {
        ui.add_space(6.0);
        setting_row(ui, t, "Language", "Interface and response language", |ui| {
            let languages = [
                "English",
                "हिन्दी (Hindi)",
                "Español",
                "Français",
                "Deutsch",
                "Português",
                "日本語",
                "中文",
                "العربية",
                "Русский",
            ];
            if let Some(sel) = combo_setting(
                ui,
                t,
                "settings-language-combo",
                &app.language,
                &languages.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                170.0,
            ) {
                language_change = Some(sel);
            }
        });
        hairline(ui, t);
        ui.add_space(4.0);
        ui.label(
            RichText::new("Appearance")
                .font(font_regular(13.5))
                .color(t.text),
        );
        ui.label(
            RichText::new("Choose light, dark, or match your system")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if appearance_tile(
                ui,
                t,
                "Light",
                Icon::Sun,
                app.theme_mode == ThemeMode::Light,
            ) {
                new_theme = Some(ThemeMode::Light);
            }
            if appearance_tile(ui, t, "Dark", Icon::Moon, app.theme_mode == ThemeMode::Dark) {
                new_theme = Some(ThemeMode::Dark);
            }
            if appearance_tile(
                ui,
                t,
                "System",
                Icon::Monitor,
                app.theme_mode == ThemeMode::System,
            ) {
                new_theme = Some(ThemeMode::System);
            }
        });
        hairline(ui, t);
        ui.add_space(4.0);
        setting_row(
            ui,
            t,
            "Font size",
            "Zoom level of the desktop interface",
            |ui| {
                ui.label(
                    RichText::new(format!("{} px", app.font_px))
                        .font(font_regular(12.5))
                        .color(t.text2),
                );
                ui.add_space(8.0);
                if button(ui, t, "+", None, false).clicked() {
                    new_font = Some((app.font_px + 1).min(18));
                }
                ui.add_space(4.0);
                if button(ui, t, "−", None, false).clicked() {
                    new_font = Some(app.font_px.saturating_sub(1).max(12));
                }
            },
        );
    });

    if let Some(lang) = language_change {
        app.language = lang.clone();
        app.save_prefs();
        app.status = format!("Language set to {}", lang);
    }
    if let Some(mode) = new_theme {
        app.set_theme_mode(ctx, mode);
    }
    if let Some(px) = new_font {
        app.font_px = px;
        app.apply_prefs_visuals(ctx);
        app.save_prefs();
    }

    ui.add_space(10.0);
    setting_card(ui, t, "Configuration file", |ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Edits made in Settings are written to the same JSON config the CLI uses. Open the file for advanced options (Freefall, hotkeys, MCP token, agent program).")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(app.runtime.config.config_file_path().display().to_string())
                .font(font_mono(11.0))
                .color(t.text2),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if button(ui, t, "Open configuration file", Some(Icon::Gear), true).clicked() {
                open_config = true;
            }
            if button(ui, t, "Copy path", Some(Icon::Copy), false).clicked() {
                copy_config = true;
            }
        });
    });

    ui.add_space(10.0);
    setting_card(ui, t, "Chat experience", |ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Saved permission preference")
                .font(font_regular(13.5))
                .color(t.text),
        );
        ui.label(
            RichText::new("How much the agent can do without asking when Plan mode is not active")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(5.0);
        let options = ["Ask Every Time", "Workspace Write", "Read Only"];
        let cur = options
            .iter()
            .position(|o| *o == app.permission)
            .unwrap_or(1);
        if let Some(sel) = segmented(ui, t, &options, cur) {
            new_perm = Some(options[sel].to_string());
        }
        ui.add_space(6.0);
        let effective = app.effective_permission_label();
        ui.label(
            RichText::new(format!("Effective access: {effective}"))
                .font(font_medium(12.5))
                .color(t.text),
        );
        ui.label(
            RichText::new(app.permission_explanation())
                .font(font_regular(11.5))
                .color(t.text3),
        );
        hairline(ui, t);
        ui.add_space(4.0);
        setting_row(
            ui,
            t,
            "Work details",
            "Show tool calls, arguments and outputs in the transcript",
            |ui| {
                if toggle_switch(ui, t, app.work_details).clicked() {
                    new_details = Some(!app.work_details);
                }
            },
        );
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "When to Collapse Work Details",
            "Hide older tool steps once a turn finishes",
            |ui| {
                let options = ["Never", "On completion", "Always"];
                let cur = options
                    .iter()
                    .position(|o| *o == app.collapse_work)
                    .unwrap_or(1);
                if let Some(sel) = segmented(ui, t, &options, cur) {
                    new_collapse = Some(options[sel].to_string());
                }
            },
        );
    });
    if let Some(perm) = new_perm {
        app.permission = perm.clone();
        app.startup_restricted_override = None;
        app.sync_registry_permission();
        app.save_prefs();
        app.status = format!(
            "Saved permission preference: {} (effective: {})",
            perm,
            app.effective_permission_label()
        );
    }
    if let Some(details) = new_details {
        app.work_details = details;
        app.save_prefs();
    }
    if let Some(collapse) = new_collapse {
        app.collapse_work = collapse.clone();
        app.status = format!("Work details collapse: {}", collapse);
        app.save_prefs();
    }
    if open_config {
        app.open_config_file();
    }
    if copy_config {
        let path = app.runtime.config.config_file_path().display().to_string();
        ctx.copy_text(path);
        app.status = "Copied config path".into();
    }
}

fn models_tab(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let mut apply_provider = false;
    let mut refresh_models = false;
    let mut chosen_model: Option<String> = None;
    let mut roster_toggled: Option<(String, bool)> = None;
    let mut add_model = false;
    let mut new_roster: Vec<String> = if app.model_roster.is_empty() {
        app.models.clone()
    } else {
        app.model_roster.clone()
    };

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Models")
                .font(font_medium(20.0))
                .color(t.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if button(
                ui,
                t,
                if app.models_loading {
                    "Refreshing..."
                } else {
                    "Refresh"
                },
                Some(Icon::Refresh),
                false,
            )
            .clicked()
            {
                refresh_models = true;
            }
        });
    });
    ui.add_space(6.0);

    setting_card(ui, t, "Active model", |ui| {
        ui.add_space(6.0);
        setting_row(
            ui,
            t,
            &app.chat_model,
            &format!("Provider: {}", app.chat_provider),
            |ui| {
                ui.label(
                    RichText::new(format!("{} model(s) in roster", new_roster.len()))
                        .font(font_regular(11.5))
                        .color(t.text3),
                );
            },
        );
    });

    setting_card(ui, t, "Model presets", |ui| {
        ui.label(RichText::new("Choose a model preset from the shared bucket. It switches this Harness provider (endpoint, model, credential, context window and vision support) and saves the same setting for CLI and desktop.").font(font_regular(11.5)).color(t.text3));
        ui.add_space(4.0);
        for provider in [
            crate::model_presets::PresetProvider::Ollama,
            crate::model_presets::PresetProvider::OpenCodeGo,
            crate::model_presets::PresetProvider::OpenCode,
            crate::model_presets::PresetProvider::Sarvam,
        ] {
            ui.label(
                RichText::new(provider.label())
                    .font(font_medium(11.5))
                    .color(t.text2),
            );
            ui.horizontal_wrapped(|ui| {
                for preset in crate::model_presets::MODEL_PRESETS
                    .iter()
                    .filter(|p| p.provider == provider)
                {
                    if button(ui, t, preset.label, Some(Icon::Sparkle), true)
                        .on_hover_text(preset.detail)
                        .clicked()
                    {
                        chosen_model = Some(preset.model.into());
                    }
                }
            });
            ui.add_space(4.0);
        }
        ui.label(RichText::new("OpenCode Go and OpenCode presets use OPENCODE_API_KEY or the saved `harness.opencode_api_key` credential; Sarvam AI presets use SARVAM_API_KEY or `harness.sarvam_api_key`; selection never launches the OpenCode CLI. Spark-X2.5 is unavailable on the installed Ollama runtime because its model architecture is unsupported.").font(font_regular(10.5)).color(t.text3));
    });

    ui.add_space(10.0);
    setting_card(ui, t, "Provider & endpoint", |ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new("OpenAI-compatible endpoint for any hosted provider, gateway, or local model server. Applying saves the config file and refreshes available models.")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(6.0);
        input_setting(
            ui,
            t,
            "Base URL",
            &mut app.settings_provider_url,
            "http://127.0.0.1:11435/v1",
            520.0,
        );
        input_setting(
            ui,
            t,
            "API key (leave blank to keep current; type `clear` to remove)",
            &mut app.settings_api_key,
            "sk-…",
            520.0,
        );
        ui.horizontal(|ui| {
            if button(ui, t, "Apply & save config", Some(Icon::Check), true).clicked() {
                apply_provider = true;
            }
            if button(ui, t, "Open config file", Some(Icon::Gear), false).clicked() {
                app.open_config_file();
            }
        });
    });

    ui.add_space(10.0);
    let models = app.models.clone();
    let current = app.chat_model.clone();
    setting_card(ui, t, "Available models (multi-model roster)", |ui| {
        ui.add_space(4.0);
        ui.label(
            RichText::new("Click a row to switch the active chat model. Use the switch to include or exclude a model from the shared multi-model roster used by the composer and agent presets.")
                .font(font_regular(11.5))
                .color(t.text3),
        );
        ui.add_space(6.0);
        if models.is_empty() {
            ui.label(
                RichText::new("No models reported by the provider. Check the API key or Ollama endpoint above.")
                    .font(font_regular(12.0))
                    .color(t.text3),
            );
        }
        for m in &models {
            let selected = m == &current;
            let in_roster = new_roster.iter().any(|r| r == m);
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            let p = ui.painter();
            if selected {
                p.rect_filled(rect, CornerRadius::same(8), t.row_selected);
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(8), t.row_hover);
            }
            paint_elided(
                p,
                Rect::from_min_max(
                    pos2(rect.left() + 10.0, rect.top()),
                    pos2(rect.right() - 60.0, rect.bottom()),
                ),
                m,
                font_mono(12.5),
                if in_roster { t.text } else { t.text_disabled },
                ui.ctx(),
            );
            if selected {
                paint_icon(
                    p,
                    Rect::from_center_size(
                        pos2(rect.right() - 58.0, rect.center().y),
                        vec2(14.0, 14.0),
                    ),
                    Icon::Check,
                    t.accent,
                    1.6,
                );
            }
            let toggle_rect = Rect::from_center_size(
                pos2(rect.right() - 24.0, rect.center().y),
                vec2(36.0, 20.0),
            );
            let toggle = switch_at(
                ui,
                ui.id().with(("model-roster-toggle", m)),
                toggle_rect,
                t,
                in_roster,
            );
            if toggle.clicked() {
                roster_toggled = Some((m.clone(), !in_roster));
            } else if resp.clicked() && !selected {
                chosen_model = Some(m.clone());
            }
        }
        ui.add_space(6.0);
        hairline(ui, t);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            text_field(
                ui,
                t,
                &mut app.settings_new_model,
                "Add a model id (e.g. qwen3.5:4b or gpt-4o-mini)",
                360.0,
            );
            ui.add_space(6.0);
            if button(ui, t, "Add model", Some(Icon::Plus), false).clicked() {
                add_model = true;
            }
        });
    });

    if let Some((model, included)) = roster_toggled {
        if included && !new_roster.contains(&model) {
            new_roster.push(model);
        } else if !included {
            new_roster.retain(|m| m != &model);
        }
    }
    if new_roster != app.model_roster && !(new_roster.is_empty() && app.model_roster.is_empty()) {
        if new_roster != app.models || !app.model_roster.is_empty() {
            app.model_roster = new_roster;
            app.save_prefs();
            app.status = format!("Model roster updated ({} model(s))", app.model_roster.len());
        }
    }
    if let Some(m) = chosen_model {
        app.set_chat_model(m);
    }

    ui.add_space(10.0);
    let mut compact_now = false;
    setting_card(ui, t, "Context window", |ui| {
        ui.add_space(4.0);
        ui.label(
            RichText::new("Provider-reported token totals are shown separately from the conservative context-occupancy estimate. The configured context window, output reserve, compaction backend and last compaction details are shared by the CLI and desktop context manager; compaction summaries never delete committed session history.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(6.0);
        for line in app.context_status_lines() {
            ui.label(RichText::new(line).font(font_regular(11.5)).color(t.text2));
        }
        ui.add_space(6.0);
        if button(
            ui,
            t,
            if app.chat_busy {
                "Compacting..."
            } else {
                "Compact conversation"
            },
            Some(Icon::Refresh),
            !app.chat_busy,
        )
        .clicked()
        {
            compact_now = true;
        }
    });
    if compact_now {
        app.compact_chat(ctx);
    }

    if refresh_models {
        app.refresh_models(ctx);
    }
    if apply_provider {
        app.save_provider_settings(ctx);
    }
    if add_model {
        app.add_custom_model();
    }
}

fn presets_tab(app: &mut IdeApp, ui: &mut Ui, t: &Theme) {
    let presets = app.runtime.agent_presets.list();
    let active_id = app.runtime.agent_presets.active_id();
    let mut use_preset: Option<String> = None;
    let mut edit_preset: Option<crate::agent_presets::AgentPreset> = None;
    let mut delete_preset: Option<String> = None;
    let mut new_preset = false;
    let mut save_preset = false;
    let mut cancel_edit = false;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Agent presets")
                .font(font_medium(20.0))
                .color(t.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if button(ui, t, "New preset", Some(Icon::Plus), false).clicked() {
                new_preset = true;
            }
        });
    });
    ui.add_space(6.0);

    let active_name = presets
        .iter()
        .find(|p| Some(&p.id) == active_id.as_ref())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Full Harness".into());
    setting_card(ui, t, &format!("Active preset: {active_name}"), |ui| {
        ui.add_space(4.0);
        ui.label(
            RichText::new("Presets bundle a role prompt, optional model override, OpenCode agent and permission level. Use one for chat or for forked subagents; changes sync with `agent_preset` and the Tools/Subagents pages.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let stats = [
                ("Presets", format!("{}", presets.len())),
                ("Tools", format!("{}", app.tool_names.len())),
                (
                    "Skills",
                    format!("{}", app.runtime.skills.summaries().len()),
                ),
                ("Mode", app.mode.clone()),
                ("Permission", app.permission.clone()),
            ];
            for (k, v) in stats {
                egui::Frame::new()
                    .fill(t.card_soft)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(10)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(k).font(font_regular(11.0)).color(t.text3));
                        ui.label(RichText::new(v).font(font_medium(13.0)).color(t.text));
                    });
            }
        });
    });

    ui.add_space(10.0);
    setting_card(ui, t, "Saved presets", |ui| {
        ui.add_space(4.0);
        for preset in &presets {
            let is_active = Some(&preset.id) == active_id.as_ref();
            egui::Frame::new()
                .fill(if is_active { t.card_soft } else { t.card })
                .stroke(Stroke::new(
                    1.0,
                    if is_active { t.accent } else { t.border },
                ))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let left_w = (ui.available_width() - 190.0).max(220.0);
                        ui.allocate_ui_with_layout(
                            vec2(left_w, 10.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_max_width(left_w);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&preset.name)
                                            .font(font_medium(13.5))
                                            .color(t.text),
                                    );
                                    if is_active {
                                        egui::Frame::new()
                                            .fill(t.accent_soft)
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::symmetric(6, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new("active")
                                                        .font(font_bold(10.5))
                                                        .color(t.accent_text),
                                                );
                                            });
                                    }
                                    egui::Frame::new()
                                        .fill(t.card_soft)
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(
                                                    preset
                                                        .model
                                                        .clone()
                                                        .unwrap_or_else(|| "default model".into()),
                                                )
                                                .font(font_mono(10.5))
                                                .color(t.text2),
                                            );
                                        });
                                    egui::Frame::new()
                                        .fill(t.card_soft)
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(&preset.permission)
                                                    .font(font_regular(10.5))
                                                    .color(t.text2),
                                            );
                                        });
                                });
                                if !preset.description.trim().is_empty() {
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(&preset.description)
                                            .font(font_regular(12.0))
                                            .color(t.text2),
                                    );
                                }
                                if !preset.system_prompt.trim().is_empty() {
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(truncate(
                                                preset.system_prompt.trim(),
                                                120,
                                            ))
                                            .font(font_mono(10.5))
                                            .color(t.text3),
                                        )
                                        .wrap(),
                                    );
                                }
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, t, "Use", None, false).clicked() {
                                use_preset = Some(preset.id.clone());
                            }
                            if presets.len() > 1 && button(ui, t, "Delete", None, false).clicked() {
                                delete_preset = Some(preset.id.clone());
                            }
                            if button(ui, t, "Edit", None, false).clicked() {
                                edit_preset = Some(preset.clone());
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        }
    });

    ui.add_space(10.0);
    let form_title = match &app.settings_preset_editing {
        Some(id) => format!(
            "Edit preset: {}",
            app.runtime
                .agent_presets
                .get(id)
                .map(|p| p.name)
                .unwrap_or_else(|| id.clone())
        ),
        None => "Create a new preset".into(),
    };
    setting_card(ui, t, &form_title, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            input_setting(
                ui,
                t,
                "Name",
                &mut app.settings_preset_name,
                "Docs Writer",
                250.0,
            );
            ui.add_space(8.0);
            input_setting(
                ui,
                t,
                "OpenCode agent (optional)",
                &mut app.settings_preset_agent,
                "plan",
                220.0,
            );
        });
        input_setting(
            ui,
            t,
            "Description",
            &mut app.settings_preset_desc,
            "What this preset is for",
            520.0,
        );
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Model override")
                        .font(font_regular(12.0))
                        .color(t.text2),
                );
                ui.add_space(2.0);
                let sentinel = "(use active/default model)";
                let current = if app.settings_preset_model.trim().is_empty() {
                    sentinel.to_string()
                } else {
                    app.settings_preset_model.clone()
                };
                let mut options = vec![sentinel.to_string()];
                options.extend(app.models.clone());
                if !app.settings_preset_model.trim().is_empty()
                    && !options.contains(&app.settings_preset_model)
                {
                    options.push(app.settings_preset_model.clone());
                }
                if let Some(sel) =
                    combo_setting(ui, t, "preset-model-combo", &current, &options, 220.0)
                {
                    app.settings_preset_model = if sel == sentinel { String::new() } else { sel };
                }
                ui.add_space(6.0);
            });
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Permission")
                        .font(font_regular(12.0))
                        .color(t.text2),
                );
                ui.add_space(2.0);
                let perms = ["Workspace Write", "Read Only", "Ask Every Time"];
                let cur = perms
                    .iter()
                    .position(|p| *p == app.settings_preset_permission)
                    .unwrap_or(0);
                if let Some(sel) = segmented(ui, t, &perms, cur) {
                    app.settings_preset_permission = perms[sel].to_string();
                }
                ui.add_space(6.0);
            });
        });
        multiline_setting(
            ui,
            t,
            "Role / system prompt",
            &mut app.settings_preset_prompt,
            "Instructions prepended when this preset is active or used for forks...",
            5,
            540.0,
        );
        if !app.settings_preset_error.is_empty() {
            ui.label(
                RichText::new(&app.settings_preset_error)
                    .font(font_regular(12.0))
                    .color(t.danger),
            );
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            let label = if app.settings_preset_editing.is_some() {
                "Save changes"
            } else {
                "Create preset"
            };
            if button(ui, t, label, Some(Icon::Check), true).clicked() {
                save_preset = true;
            }
            if app.settings_preset_editing.is_some()
                && button(ui, t, "Cancel", Some(Icon::X), false).clicked()
            {
                cancel_edit = true;
            }
        });
    });

    ui.add_space(10.0);
    setting_card(ui, t, "Subagent defaults", |ui| {
        ui.add_space(6.0);
        setting_row(
            ui,
            t,
            "Program",
            "External agent CLI used for forks",
            |ui| {
                ui.label(
                    RichText::new(&app.runtime.agents.config().program)
                        .font(font_mono(11.5))
                        .color(t.text2),
                );
            },
        );
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "Timeout",
            "Maximum runtime for a forked agent",
            |ui| {
                ui.label(
                    RichText::new(format!("{}s", app.runtime.agents.config().timeout_secs))
                        .font(font_regular(12.5))
                        .color(t.text2),
                );
            },
        );
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "Default directory",
            "Where forked agents run",
            |ui| {
                ui.label(
                    RichText::new(truncate(
                        &app.runtime.workspace_root.display().to_string(),
                        40,
                    ))
                    .font(font_mono(11.5))
                    .color(t.text2),
                );
            },
        );
    });

    if new_preset {
        app.settings_preset_editing = None;
        app.settings_preset_name.clear();
        app.settings_preset_desc.clear();
        app.settings_preset_model.clear();
        app.settings_preset_agent.clear();
        app.settings_preset_permission = "Workspace Write".into();
        app.settings_preset_prompt.clear();
        app.settings_preset_error.clear();
    }
    if let Some(preset) = edit_preset {
        app.settings_preset_editing = Some(preset.id.clone());
        app.settings_preset_name = preset.name.clone();
        app.settings_preset_desc = preset.description.clone();
        app.settings_preset_model = preset.model.clone().unwrap_or_default();
        app.settings_preset_agent = preset.agent.clone().unwrap_or_default();
        app.settings_preset_permission = preset.permission.clone();
        app.settings_preset_prompt = preset.system_prompt.clone();
        app.settings_preset_error.clear();
    }
    if let Some(id) = use_preset {
        app.apply_agent_preset(&id);
        app.agent_preset_id = id;
    }
    if let Some(id) = delete_preset {
        match app.runtime.agent_presets.delete(&id) {
            Ok(removed) => app.status = format!("Deleted agent preset {}", removed.name),
            Err(e) => app.status = format!("Could not delete preset: {e:#}"),
        }
    }
    if cancel_edit {
        app.settings_preset_editing = None;
        app.settings_preset_name.clear();
        app.settings_preset_desc.clear();
        app.settings_preset_model.clear();
        app.settings_preset_agent.clear();
        app.settings_preset_prompt.clear();
        app.settings_preset_error.clear();
    }
    if save_preset {
        let model = app.settings_preset_model.trim().to_string();
        let agent = app.settings_preset_agent.trim().to_string();
        let result = if let Some(id) = app.settings_preset_editing.clone() {
            app.runtime.agent_presets.update(
                &id,
                Some(&app.settings_preset_name),
                Some(&app.settings_preset_desc),
                Some(&model),
                false,
                Some(&agent),
                Some(&app.settings_preset_permission),
                Some(&app.settings_preset_prompt),
            )
        } else {
            app.runtime.agent_presets.create(
                &app.settings_preset_name,
                &app.settings_preset_desc,
                if model.is_empty() { None } else { Some(&model) },
                if agent.is_empty() { None } else { Some(&agent) },
                &app.settings_preset_permission,
                &app.settings_preset_prompt,
            )
        };
        match result {
            Ok(saved) => {
                let was_editing = app.settings_preset_editing.is_some();
                app.status = format!(
                    "{} agent preset {}",
                    if was_editing { "Updated" } else { "Created" },
                    saved.name
                );
                app.settings_preset_editing = None;
                app.settings_preset_name.clear();
                app.settings_preset_desc.clear();
                app.settings_preset_model.clear();
                app.settings_preset_agent.clear();
                app.settings_preset_prompt.clear();
                app.settings_preset_error.clear();
                if app.runtime.agent_presets.active_id().as_deref() == Some(saved.id.as_str()) {
                    app.apply_agent_preset(&saved.id);
                }
            }
            Err(e) => app.settings_preset_error = format!("{e:#}"),
        }
    }
}

fn remote_tab(app: &mut IdeApp, ui: &mut Ui, ctx: &egui::Context, t: &Theme) {
    let mut start_remote = false;
    let mut stop_remote = false;
    let mut generate_token = false;
    let mut copy_token = false;
    let mut copy_pairing = false;
    let mut open_config = false;

    ui.label(
        RichText::new("Remote connection")
            .font(font_medium(20.0))
            .color(t.text),
    );
    ui.add_space(6.0);

    setting_card(ui, t, "Remote MCP & mobile pairing", |ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Expose this Harness instance over streamable HTTP so mobile, browser or other MCP clients can connect. Changes update the config file; the same endpoint works with `harness serve-http`.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Server")
                    .font(font_regular(12.5))
                    .color(t.text2),
            );
            let running = app.remote_server.is_some();
            egui::Frame::new()
                .fill(if running { t.accent_soft } else { t.card_soft })
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(7, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(if running { "running" } else { "stopped" })
                            .font(font_bold(10.5))
                            .color(if running { t.accent_text } else { t.text2 }),
                    );
                });
        });
        ui.add_space(6.0);
        input_setting(
            ui,
            t,
            "Listen address",
            &mut app.settings_remote_addr,
            "127.0.0.1:8788",
            320.0,
        );
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                input_setting(
                    ui,
                    t,
                    "Bearer token (optional but recommended for non-localhost)",
                    &mut app.settings_remote_token,
                    "hns-…",
                    360.0,
                );
            });
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    if button(ui, t, "Generate token", Some(Icon::Refresh), false).clicked() {
                        generate_token = true;
                    }
                    if button(ui, t, "Copy token", Some(Icon::Copy), false).clicked() {
                        copy_token = true;
                    }
                });
            });
        });
        if app.remote_server.is_some() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Endpoint: http://{}/mcp  ·  header: Authorization: Bearer {}",
                    app.settings_remote_addr,
                    if app.settings_remote_token.trim().is_empty() {
                        "<no token set>"
                    } else {
                        app.settings_remote_token.trim()
                    }
                ))
                .font(font_mono(11.0))
                .color(t.text2),
            );
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if button_enabled(
                ui,
                t,
                if app.remote_server.is_some() {
                    "Server running"
                } else {
                    "Save & start server"
                },
                Some(Icon::Play),
                true,
                app.remote_server.is_none(),
            )
            .clicked()
            {
                start_remote = true;
            }
            if button_enabled(
                ui,
                t,
                "Stop server",
                Some(Icon::Stop),
                false,
                app.remote_server.is_some(),
            )
            .clicked()
            {
                stop_remote = true;
            }
            if button(ui, t, "Copy pairing details", Some(Icon::Copy), false).clicked() {
                copy_pairing = true;
            }
        });
    });

    ui.add_space(10.0);
    setting_card(ui, t, "Co-work & sharing", |ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Claude Code style co-work: start the remote server above and connect another device with the paired endpoint + token. Share a session as a local bundle with `/share` or `/export <file>` from the CLI, or export JSON with `harness session export`.")
                .font(font_regular(12.0))
                .color(t.text3),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let token = app.settings_remote_token.trim().to_string();
            let code = if token.is_empty() {
                "set a token to pair".to_string()
            } else {
                let suffix: String = token
                    .chars()
                    .rev()
                    .take(6)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("harness-{}", suffix)
            };
            ui.label(
                RichText::new("Pair code")
                    .font(font_regular(12.0))
                    .color(t.text2),
            );
            egui::Frame::new()
                .fill(t.code_bg)
                .stroke(Stroke::new(1.0, t.border))
                .corner_radius(7)
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(RichText::new(&code).font(font_mono(12.0)).color(t.text));
                });
        });
    });

    ui.add_space(10.0);
    let ff = app.runtime.freefall_status();
    setting_card(ui, t, "Freefall bridge", |ui| {
        ui.add_space(6.0);
        setting_row(
            ui,
            t,
            if ff.connected {
                "Connected"
            } else {
                "Not connected"
            },
            &format!("Transport: {} · {} tools", ff.transport, ff.tool_count),
            |ui| {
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
                    app.reconnect_freefall(ui.ctx());
                }
            },
        );
        if let Some(err) = &ff.error {
            ui.label(RichText::new(err).font(font_regular(11.5)).color(t.warn));
        }
    });

    ui.add_space(10.0);
    setting_card(ui, t, "MCP server", |ui| {
        ui.add_space(6.0);
        setting_row(ui, t, "Workspace", "Mounted as the default project", |ui| {
            ui.label(
                RichText::new(truncate(
                    &app.runtime.workspace_root.display().to_string(),
                    44,
                ))
                .font(font_mono(11.5))
                .color(t.text2),
            );
        });
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "Data directory",
            "Sessions, plugins, schedules and preferences",
            |ui| {
                ui.label(
                    RichText::new(truncate(&app.runtime.data_dir.display().to_string(), 44))
                        .font(font_mono(11.5))
                        .color(t.text2),
                );
            },
        );
        hairline(ui, t);
        setting_row(ui, t, "Config file", "Shared with CLI commands", |ui| {
            if button(ui, t, "Open", Some(Icon::Gear), false).clicked() {
                open_config = true;
            }
        });
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "Transports",
            "Run `harness serve-http` or `harness serve-stdio`",
            |ui| {
                ui.label(
                    RichText::new("HTTP · stdio")
                        .font(font_regular(12.5))
                        .color(t.text2),
                );
            },
        );
        hairline(ui, t);
        setting_row(
            ui,
            t,
            "Plan hotkey",
            "Opens a new code plan from anywhere",
            |ui| {
                ui.label(
                    RichText::new(app.runtime.hotkey.display())
                        .font(font_mono(11.5))
                        .color(t.text2),
                );
            },
        );
    });

    if generate_token {
        app.generate_remote_token();
    }
    if copy_token {
        let token = app.settings_remote_token.trim().to_string();
        ctx.copy_text(token);
        app.status = "Copied remote access token".into();
    }
    if copy_pairing {
        let token = app.settings_remote_token.trim().to_string();
        let text = format!(
            "Harness remote MCP endpoint: http://{}/mcp\nAuthorization: Bearer {}",
            app.settings_remote_addr,
            if token.is_empty() {
                "<no token>"
            } else {
                token.as_str()
            }
        );
        ctx.copy_text(text);
        app.status = "Copied pairing details".into();
    }
    if start_remote {
        app.start_remote_server(ctx);
    }
    if stop_remote {
        app.stop_remote_server();
    }
    if open_config {
        app.open_config_file();
    }
}
