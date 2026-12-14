//! Native renderer for any third-party extension's declarative `UiTree` panel.

use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{ControlSize, Variant};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, Sizing};
use craft::ui::display::Progress;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use filmcraft_extension_api::{CueItemAction, StatusTone, UiEvent, UiNode};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::dock::PanelKind;
use crate::native_dialogs::FileDialog;

#[derive(Clone)]
enum HostUiAction {
    PickFile {
        ext_id: String,
        panel_id: String,
        target_field_id: String,
        title: String,
        exts: Vec<String>,
    },
    OpenUrl(String),
}

#[derive(Clone, Debug)]
struct CaptionPreviewStyle {
    font: String,
    font_style: String,
    size: f32,
    line_spacing: f32,
    align: String,
    anchor: String,
    margin: f32,
    color: [u8; 4],
    background: bool,
    background_color: [u8; 4],
    outline: f32,
    outline_color: [u8; 4],
    shadow: f32,
    shadow_color: [u8; 4],
    shadow_offset: [f32; 2],
    highlight_color: [u8; 4],
    language: String,
    highlight_keywords: bool,
}

impl Default for CaptionPreviewStyle {
    fn default() -> Self {
        Self {
            font: "Inter".into(),
            font_style: "SemiBold".into(),
            size: 54.0,
            line_spacing: 1.25,
            align: "center".into(),
            anchor: "bottom".into(),
            margin: 0.08,
            color: [255, 255, 255, 255],
            background: true,
            background_color: [0, 0, 0, 191],
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            shadow: 0.0,
            shadow_color: [0, 0, 0, 180],
            shadow_offset: [2.0, 2.0],
            highlight_color: [255, 224, 64, 255],
            language: "hinglish".into(),
            highlight_keywords: true,
        }
    }
}

impl CaptionPreviewStyle {
    fn scan_nodes(&mut self, nodes: &[UiNode]) {
        for n in nodes {
            match n {
                UiNode::Column { children }
                | UiNode::Row { children }
                | UiNode::Group { children, .. }
                | UiNode::Tabs { children, .. } => self.scan_nodes(children),
                UiNode::Select { id, value, .. } => match id.as_str() {
                    "style_font_style" => self.font_style = value.clone(),
                    "style_align" => self.align = value.clone(),
                    "style_anchor" => self.anchor = value.clone(),
                    "language" => self.language = value.clone(),
                    _ => {}
                },
                UiNode::TextInput { id, value, .. } if id == "style_font" => {
                    self.font = value.clone();
                }
                UiNode::Slider { id, value, .. } | UiNode::NumberInput { id, value, .. } => {
                    let v = *value as f32;
                    match id.as_str() {
                        "style_size" => self.size = v,
                        "style_line_spacing" => self.line_spacing = v,
                        "style_margin" => self.margin = v,
                        "style_outline" => self.outline = v,
                        "style_shadow" => self.shadow = v,
                        "style_shadow_dx" => self.shadow_offset[0] = v,
                        "style_shadow_dy" => self.shadow_offset[1] = v,
                        _ => {}
                    }
                }
                UiNode::Checkbox { id, checked, .. } => match id.as_str() {
                    "style_bg" => self.background = *checked,
                    "seg_highlight" => self.highlight_keywords = *checked,
                    _ => {}
                },
                UiNode::ColorPicker { id, rgba, .. } => match id.as_str() {
                    "style_color" => self.color = *rgba,
                    "style_bg_color" => self.background_color = *rgba,
                    "style_outline_color" => self.outline_color = *rgba,
                    "style_shadow_color" => self.shadow_color = *rgba,
                    "style_highlight_color" => self.highlight_color = *rgba,
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, slot: u32) {
    let Some(entry) = app
        .ui
        .extensions
        .open_panels
        .iter()
        .find(|p| p.slot == slot)
        .cloned()
    else {
        ui.label("Extension panel slot is no longer active.");
        return;
    };
    let ext_id = entry.extension_id;
    let panel_id = entry.panel_id;

    let Some(ext) = app.session.extensions.store.get(&ext_id).cloned() else {
        ui.label(format!("Extension `{ext_id}` is not installed."));
        return;
    };

    if !ext.enabled {
        let rect = ui.max_rect();
        let ui = &mut super::padded_body(ui, rect);
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.heading(&entry.title);
        ui.label(format!("`{}` is disabled.", ext.manifest.name));
        ui.horizontal(|ui| {
            if Button::new("Enable Extension")
                .variant(Variant::PRIMARY)
                .tooltip("Enable this extension and start its panel")
                .show(ui)
                .clicked()
            {
                let _ = app
                    .session
                    .execute("extensions.enable", json!({ "id": ext_id }));
            }
            if Button::new("Open Extensions Manager")
                .tooltip("Open the Extensions Manager panel")
                .show(ui)
                .clicked()
            {
                app.show_panel(PanelKind::Extensions);
            }
        });
        return;
    }

    if let Some(err) = app.session.extensions.panel_errors.get(&ext_id).cloned() {
        let rect = ui.max_rect();
        let ui = &mut super::padded_body(ui, rect);
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.heading(&entry.title);
        Notice::new(
            Tone::Bad,
            format!("Extension stopped safely (FilmCraft remains unaffected): {err}"),
        )
        .layout(NoticeLayout::Inline)
        .show(ui);
        if Button::new("Restart Extension")
            .variant(Variant::PRIMARY)
            .tooltip("Restart the extension process")
            .show(ui)
            .clicked()
        {
            let _ = app
                .session
                .execute("extensions.restart", json!({ "id": ext_id }));
            let _ = filmcraft_engine::extensions::render_panel(&mut app.session, &ext_id, &panel_id);
        }
        return;
    }

    if !app
        .session
        .extensions
        .panel_trees
        .contains_key(&(ext_id.clone(), panel_id.clone()))
    {
        let _ = filmcraft_engine::extensions::render_panel(&mut app.session, &ext_id, &panel_id);
    }

    let Some(tree) = app
        .session
        .extensions
        .panel_trees
        .get(&(ext_id.clone(), panel_id.clone()))
        .cloned()
    else {
        ui.label("Loading extension panel...");
        return;
    };

    let mut preview_style = CaptionPreviewStyle::default();
    preview_style.scan_nodes(&tree.root);

    let mut events = Vec::new();
    let mut host_actions = Vec::new();
    let ctx = ui.ctx().clone();
    let rect = ui.max_rect();
    let padded = &mut super::padded_body(ui, rect);
    padded.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    padded.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

    egui::ScrollArea::vertical()
        .id_salt(("ext_panel_scroll", slot))
        .auto_shrink([false, false])
        .show(padded, |ui| {
            ui.set_max_width((ui.available_width() - 6.0).max(160.0));
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            render_nodes(
                ui,
                &ext_id,
                &panel_id,
                &tree.root,
                &preview_style,
                &mut app.ui.extensions.text_drafts,
                &mut events,
                &mut host_actions,
            );
            ui.add_space(20.0);
        });

    for act in host_actions {
        match act {
            HostUiAction::PickFile {
                ext_id,
                panel_id,
                target_field_id,
                title,
                exts,
            } => {
                let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                app.pick_ui_file_dialog(FileDialog::open_file(&title, &ext_refs), move |app, paths| {
                    if let Some(p) = paths.into_iter().next() {
                        let key = format!("{ext_id}:{panel_id}:{target_field_id}");
                        app.ui.extensions.text_drafts.insert(key, p.clone());
                        if let Err(err) = filmcraft_engine::extensions::send_panel_event(
                            &mut app.session,
                            &ext_id,
                            &panel_id,
                            UiEvent::ValueChanged {
                                id: target_field_id,
                                value: Value::String(p),
                            },
                        ) {
                            app.ui.status = err.to_string();
                        }
                    }
                });
            }
            HostUiAction::OpenUrl(url) => {
                ctx.open_url(egui::OpenUrl::new_tab(url));
            }
        }
    }

    for ev in events {
        if let Err(err) =
            filmcraft_engine::extensions::send_panel_event(&mut app.session, &ext_id, &panel_id, ev)
        {
            app.ui.status = err.to_string();
        }
    }
}

fn next_hint(nodes: &[UiNode], idx: usize) -> Option<&str> {
    if let Some(UiNode::Text {
        text,
        muted: true,
        monospace: false,
    }) = nodes.get(idx + 1)
    {
        return text.strip_prefix("hint:");
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render_nodes(
    ui: &mut egui::Ui,
    ext_id: &str,
    panel_id: &str,
    nodes: &[UiNode],
    preview_style: &CaptionPreviewStyle,
    drafts: &mut std::collections::BTreeMap<String, String>,
    events: &mut Vec<UiEvent>,
    host_actions: &mut Vec<HostUiAction>,
) {
    let mut skip_next_hint = false;
    for (idx, node) in nodes.iter().enumerate() {
        if skip_next_hint {
            skip_next_hint = false;
            continue;
        }
        let hint = next_hint(nodes, idx);
        render_node(
            ui,
            ext_id,
            panel_id,
            node,
            hint,
            preview_style,
            drafts,
            events,
            host_actions,
        );
        if hint.is_some()
            && !matches!(
                node,
                UiNode::Column { .. }
                    | UiNode::Row { .. }
                    | UiNode::Group { .. }
                    | UiNode::Tabs { .. }
            )
        {
            skip_next_hint = true;
        }
    }
}

fn form_label_width(avail_w: f32) -> Option<f32> {
    if avail_w >= 330.0 {
        Some((avail_w * 0.36).clamp(112.0, 165.0))
    } else {
        None
    }
}

fn draw_form_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    draw_ctrl: impl FnOnce(&mut egui::Ui, f32) -> R,
) -> R {
    let avail_w = ui.available_width();
    if let Some(lw) = form_label_width(avail_w) {
        let ctrl_w = (avail_w - lw - 8.0).max(90.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let lbl_resp = ui
                .allocate_ui_with_layout(
                    egui::vec2(lw, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| ui.label(label),
                )
                .inner;
            if !tooltip.is_empty() {
                lbl_resp.on_hover_text(tooltip);
            }
            ui.allocate_ui_with_layout(
                egui::vec2(ctrl_w, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| draw_ctrl(ui, ctrl_w),
            )
            .inner
        })
        .inner
    } else {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if !label.is_empty() {
                ui.label(label).on_hover_text(tooltip);
            }
            let ctrl_w = ui.available_width().max(100.0);
            draw_ctrl(ui, ctrl_w)
        })
        .inner
    }
}

fn render_inline_hint(ui: &mut egui::Ui, hint: Option<&str>) {
    if let Some(h) = hint {
        ui.add_space(-2.0);
        ui.small(egui::RichText::new(h.trim()).color(ui.visuals().weak_text_color()));
    }
}

fn rgba_to_c32(c: [u8; 4]) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

fn draw_caption_live_preview(ui: &mut egui::Ui, st: &CaptionPreviewStyle) {
    let w = ui.available_width().clamp(200.0, 460.0);
    let h = (w * 9.0 / 16.0).clamp(112.0, 210.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let p = ui.painter_at(rect);

    // Dark cinema preview frame background + subtle 16:9 composition guide
    p.rect_filled(rect, 6.0, egui::Color32::from_rgb(18, 21, 28));
    p.rect_stroke(
        rect,
        6.0,
        ui.visuals().widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let safe = rect.shrink2(egui::vec2(w * 0.06, h * 0.08));
    p.rect_stroke(
        safe,
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
        egui::StrokeKind::Inside,
    );

    let sample_prefix = if st.language == "hinglish" || st.language.starts_with("hi") {
        "Namaste doston, welcome to "
    } else {
        "Make your videos shine with "
    };
    let sample_key = "FilmCraft Captions";

    let scale = w / 1280.0;
    let font_px = (st.size * scale * 1.45).clamp(11.0, 28.0);
    let font_id = egui::FontId::proportional(font_px);

    let full_text = format!("{sample_prefix}{sample_key}");
    let text_galley = p.layout_no_wrap(full_text.clone(), font_id.clone(), rgba_to_c32(st.color));
    let prefix_galley = p.layout_no_wrap(sample_prefix.into(), font_id.clone(), rgba_to_c32(st.color));
    let key_color = if st.highlight_keywords {
        rgba_to_c32(st.highlight_color)
    } else {
        rgba_to_c32(st.color)
    };
    let key_galley = p.layout_no_wrap(sample_key.into(), font_id, key_color);

    let total_w = text_galley.size().x;
    let total_h = text_galley.size().y * st.line_spacing.clamp(0.9, 1.5);
    let pad_x = 10.0;
    let pad_y = 5.0;
    let margin_y = (st.margin.clamp(0.0, 0.45) * h).max(8.0);
    let margin_x = (w * 0.06).max(10.0);

    let text_x = match st.align.as_str() {
        "left" => rect.min.x + margin_x,
        "right" => rect.max.x - margin_x - total_w,
        _ => rect.center().x - total_w * 0.5,
    };
    let text_y = match st.anchor.as_str() {
        "top" => rect.min.y + margin_y,
        "middle" => rect.center().y - total_h * 0.5,
        _ => rect.max.y - margin_y - text_galley.size().y,
    };
    let text_pos = egui::pos2(text_x, text_y);

    if st.background {
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(text_pos.x - pad_x, text_pos.y - pad_y),
            egui::vec2(total_w + pad_x * 2.0, text_galley.size().y + pad_y * 2.0),
        );
        p.rect_filled(box_rect, 4.0, rgba_to_c32(st.background_color));
    }

    if st.shadow > 0.1 {
        let off = egui::vec2(st.shadow_offset[0] * scale * 2.5, st.shadow_offset[1] * scale * 2.5);
        let sh_galley = p.layout_no_wrap(full_text.clone(), prefix_galley.job.sections[0].format.font_id.clone(), rgba_to_c32(st.shadow_color));
        p.galley(text_pos + off, sh_galley, egui::Color32::TRANSPARENT);
    }

    if st.outline > 0.5 {
        let ow = (st.outline * scale * 1.8).clamp(0.8, 2.5);
        let oc = rgba_to_c32(st.outline_color);
        let fid = prefix_galley.job.sections[0].format.font_id.clone();
        for dx in [-ow, ow] {
            for dy in [-ow, ow] {
                let og = p.layout_no_wrap(full_text.clone(), fid.clone(), oc);
                p.galley(text_pos + egui::vec2(dx, dy), og, egui::Color32::TRANSPARENT);
            }
        }
    }

    p.galley(text_pos, prefix_galley.clone(), egui::Color32::TRANSPARENT);
    let key_pos = egui::pos2(text_pos.x + prefix_galley.size().x, text_pos.y);
    p.galley(key_pos, key_galley, egui::Color32::TRANSPARENT);

    resp.on_hover_text(format!(
        "Live preview: {} {} · {:.0}px · align {} · anchor {}",
        st.font, st.font_style, st.size, st.align, st.anchor
    ));
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    ui: &mut egui::Ui,
    ext_id: &str,
    panel_id: &str,
    node: &UiNode,
    hint: Option<&str>,
    preview_style: &CaptionPreviewStyle,
    drafts: &mut std::collections::BTreeMap<String, String>,
    events: &mut Vec<UiEvent>,
    host_actions: &mut Vec<HostUiAction>,
) {
    match node {
        UiNode::Column { children } => {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
            });
        }
        UiNode::Row { children } => {
            // Compact status banner + single button bar pattern
            if let Some(UiNode::StatusBanner { tone, title, detail }) = children.first()
                && children.len() == 2
                && let Some(UiNode::Button {
                    id,
                    label,
                    primary,
                    enabled,
                    tooltip,
                }) = children.get(1)
            {
                let bg = match tone {
                    StatusTone::Error => egui::Color32::from_rgba_unmultiplied(170, 52, 52, 36),
                    StatusTone::Warning => egui::Color32::from_rgba_unmultiplied(180, 130, 42, 32),
                    StatusTone::Good => egui::Color32::from_rgba_unmultiplied(46, 150, 86, 32),
                    StatusTone::Neutral => ui.visuals().faint_bg_color,
                };
                let stroke_color = match tone {
                    StatusTone::Error => ui.visuals().error_fg_color,
                    StatusTone::Warning => ui.visuals().warn_fg_color,
                    StatusTone::Good => egui::Color32::from_rgb(76, 196, 118),
                    StatusTone::Neutral => ui.visuals().widgets.noninteractive.bg_stroke.color,
                };
                egui::Frame::NONE
                    .fill(bg)
                    .stroke(egui::Stroke::new(1.0, stroke_color))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_min_width((ui.available_width() - 2.0).max(160.0));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                            let msg = if detail.is_empty() {
                                title.clone()
                            } else {
                                format!("{title}: {detail}")
                            };
                            ui.label(egui::RichText::new(msg).color(stroke_color));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                render_button_node(
                                    ui,
                                    ext_id,
                                    panel_id,
                                    id,
                                    label,
                                    *primary,
                                    *enabled,
                                    tooltip.as_deref(),
                                    events,
                                    host_actions,
                                );
                            });
                        });
                    });
                return;
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
            });
        }
        UiNode::Group {
            title,
            collapsible,
            open,
            children,
        } => {
            if title == "Live Caption Preview" {
                egui::Frame::group(ui.style())
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.strong(title);
                        ui.add_space(4.0);
                        draw_caption_live_preview(ui, preview_style);
                        if !children.is_empty() {
                            ui.add_space(4.0);
                            render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
                        }
                    });
            } else if *collapsible {
                egui::CollapsingHeader::new(title)
                    .default_open(*open)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
                    });
            } else {
                egui::Frame::group(ui.style())
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width((ui.available_width() - 4.0).max(150.0));
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        if !title.is_empty() {
                            ui.strong(title);
                        }
                        render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
                    });
            }
        }
        UiNode::Tabs {
            id,
            active,
            tabs,
            children,
        } => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for (idx, t) in tabs.iter().enumerate() {
                    let is_act = idx == *active;
                    if Button::new(t.label.clone())
                        .variant(if is_act {
                            Variant::PRIMARY
                        } else {
                            Variant::look(Emphasis::Ghost, Tone::Neutral)
                        })
                        .size(ControlSize::Sm)
                        .tooltip(format!("Switch to {} tab", t.label))
                        .show(ui)
                        .clicked()
                    {
                        events.push(UiEvent::TabSelected {
                            id: id.clone(),
                            index: idx,
                        });
                    }
                }
            });
            ui.separator();
            render_nodes(ui, ext_id, panel_id, children, preview_style, drafts, events, host_actions);
        }
        UiNode::Heading { text } => {
            ui.heading(text);
        }
        UiNode::Text {
            text,
            muted,
            monospace,
        } => {
            let clean = text.strip_prefix("hint:").unwrap_or(text.as_str());
            let rich = if *monospace {
                egui::RichText::new(clean).monospace()
            } else if *muted {
                egui::RichText::new(clean).small().color(ui.visuals().weak_text_color())
            } else {
                egui::RichText::new(clean)
            };
            ui.label(rich);
        }
        UiNode::Divider => {
            ui.separator();
        }
        UiNode::StatusBanner { tone, title, detail } => {
            let ct = match tone {
                StatusTone::Neutral | StatusTone::Good => Tone::Neutral,
                StatusTone::Warning => Tone::Accent,
                StatusTone::Error => Tone::Bad,
            };
            let msg = if detail.is_empty() {
                title.clone()
            } else {
                format!("{title}: {detail}")
            };
            Notice::new(ct, msg).layout(NoticeLayout::Inline).show(ui);
        }
        UiNode::Badge { text, tone } => {
            let color = match tone {
                StatusTone::Good => egui::Color32::from_rgb(76, 196, 118),
                StatusTone::Warning => ui.visuals().warn_fg_color,
                StatusTone::Error => ui.visuals().error_fg_color,
                StatusTone::Neutral => ui.visuals().text_color(),
            };
            ui.colored_label(color, format!("[{text}]"));
        }
        UiNode::Button {
            id,
            label,
            primary,
            enabled,
            tooltip,
        } => {
            render_button_node(
                ui,
                ext_id,
                panel_id,
                id,
                label,
                *primary,
                *enabled,
                tooltip.as_deref().or(hint),
                events,
                host_actions,
            );
            render_inline_hint(ui, hint);
        }
        UiNode::Checkbox {
            id,
            label,
            checked,
            enabled,
        } => {
            let mut cur = *checked;
            let tip = hint.unwrap_or(label.as_str());
            if ui
                .add_enabled(*enabled, egui::Checkbox::new(&mut cur, label))
                .on_hover_text(tip)
                .changed()
            {
                events.push(UiEvent::ValueChanged {
                    id: id.clone(),
                    value: Value::Bool(cur),
                });
            }
            render_inline_hint(ui, hint);
        }
        UiNode::Select {
            id,
            label,
            value,
            options,
            enabled,
        } => {
            let prev = value.clone();
            let mut cur = value.clone();
            let entries: Vec<_> = options
                .iter()
                .map(|o| Entry::new(o.value.clone(), o.label.clone()))
                .collect();
            let tip = hint.unwrap_or(label.as_str());
            ui.add_enabled_ui(*enabled, |ui| {
                if label.is_empty() {
                    let out = Select::new(id.clone(), Bind::bound(&mut cur), &entries)
                        .sizing(Sizing::FillWidth)
                        .show(ui);
                    out.response.on_hover_text(tip);
                } else {
                    draw_form_row(ui, label, tip, |ui, _| {
                        let out = Select::new(label.clone(), Bind::bound(&mut cur), &entries)
                            .sizing(Sizing::FillWidth)
                            .show(ui);
                        out.response.on_hover_text(tip);
                    });
                }
            });
            if cur != prev {
                events.push(UiEvent::ValueChanged {
                    id: id.clone(),
                    value: Value::String(cur),
                });
            }
            render_inline_hint(ui, hint);
        }
        UiNode::TextInput {
            id,
            label,
            value,
            placeholder,
            multiline,
            enabled,
        } => {
            let key = format!("{ext_id}:{panel_id}:{id}");
            let draft = drafts.entry(key).or_insert_with(|| value.clone());
            let tip = hint.unwrap_or(if label.is_empty() { placeholder.as_str() } else { label.as_str() });
            ui.add_enabled_ui(*enabled, |ui| {
                if !multiline {
                    if label.is_empty() {
                        let resp = ui
                            .add(egui::TextEdit::singleline(draft).hint_text(placeholder))
                            .on_hover_text(tip);
                        if !resp.has_focus() && draft != value {
                            *draft = value.clone();
                        }
                        if resp.changed() {
                            events.push(UiEvent::ValueChanged {
                                id: id.clone(),
                                value: Value::String(draft.clone()),
                            });
                        }
                    } else {
                        draw_form_row(ui, label, tip, |ui, ctrl_w| {
                            let resp = ui
                                .add(
                                    egui::TextEdit::singleline(draft)
                                        .desired_width(ctrl_w.max(100.0))
                                        .hint_text(placeholder),
                                )
                                .on_hover_text(tip);
                            if !resp.has_focus() && draft != value {
                                *draft = value.clone();
                            }
                            if resp.changed() {
                                events.push(UiEvent::ValueChanged {
                                    id: id.clone(),
                                    value: Value::String(draft.clone()),
                                });
                            }
                        });
                    }
                } else {
                    if !label.is_empty() {
                        ui.label(label).on_hover_text(tip);
                    }
                    let resp = ui
                        .add(
                            egui::TextEdit::multiline(draft)
                                .hint_text(placeholder)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        )
                        .on_hover_text(tip);
                    if !resp.has_focus() && draft != value {
                        *draft = value.clone();
                    }
                    if resp.changed() {
                        events.push(UiEvent::ValueChanged {
                            id: id.clone(),
                            value: Value::String(draft.clone()),
                        });
                    }
                }
            });
            render_inline_hint(ui, hint);
        }
        UiNode::NumberInput {
            id,
            label,
            value,
            min,
            max,
            step,
            decimals,
            unit,
            enabled,
        } => {
            let mut cur = *value;
            let fallback_tip = format!("{label} ({min} to {max}{unit})");
            let tip = hint.unwrap_or(fallback_tip.as_str());
            let changed = draw_form_row(ui, label, tip, |ui, _| {
                let mut any = false;
                ui.add_enabled_ui(*enabled, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let step_delta = if *step > 0.0 { *step } else { 1.0 };
                        if ui
                            .small_button("-")
                            .on_hover_text(format!("Decrease {label}"))
                            .clicked()
                        {
                            cur = (cur - step_delta).clamp(*min, *max);
                            any = true;
                        }
                        let mut dv = egui::DragValue::new(&mut cur)
                            .range(*min..=*max)
                            .speed(step_delta)
                            .max_decimals(*decimals);
                        if !unit.is_empty() {
                            dv = dv.suffix(unit);
                        }
                        if ui.add(dv).on_hover_text(tip).changed() {
                            any = true;
                        }
                        if ui
                            .small_button("+")
                            .on_hover_text(format!("Increase {label}"))
                            .clicked()
                        {
                            cur = (cur + step_delta).clamp(*min, *max);
                            any = true;
                        }
                    });
                });
                any
            });
            if changed {
                events.push(UiEvent::ValueChanged {
                    id: id.clone(),
                    value: json!(cur),
                });
            }
            render_inline_hint(ui, hint);
        }
        UiNode::Slider {
            id,
            label,
            value,
            min,
            max,
            step,
            unit,
            enabled,
        } => {
            let mut cur = *value;
            let fallback_tip = format!("{label} ({min} to {max}{unit})");
            let tip = hint.unwrap_or(fallback_tip.as_str());
            let changed = draw_form_row(ui, label, tip, |ui, ctrl_w| {
                ui.spacing_mut().slider_width = (ctrl_w - 64.0).clamp(80.0, 220.0);
                let mut slider = egui::Slider::new(&mut cur, *min..=*max);
                if *step > 0.0 {
                    slider = slider.step_by(*step);
                }
                if !unit.is_empty() {
                    slider = slider.suffix(unit);
                }
                ui.add_enabled(*enabled, slider).on_hover_text(tip).changed()
            });
            if changed {
                events.push(UiEvent::ValueChanged {
                    id: id.clone(),
                    value: json!(cur),
                });
            }
            render_inline_hint(ui, hint);
        }
        UiNode::ColorPicker {
            id,
            label,
            rgba,
            enabled,
        } => {
            let mut cur = *rgba;
            let tip = hint.unwrap_or(label.as_str());
            ui.add_enabled_ui(*enabled, |ui| {
                draw_form_row(ui, label, tip, |ui, _| {
                    if ui
                        .color_edit_button_srgba_unmultiplied(&mut cur)
                        .on_hover_text(tip)
                        .changed()
                    {
                        events.push(UiEvent::ValueChanged {
                            id: id.clone(),
                            value: json!(cur),
                        });
                    }
                });
            });
            render_inline_hint(ui, hint);
        }
        UiNode::ProgressBar {
            fraction,
            label,
            indeterminate,
        } => {
            let f = if *indeterminate {
                0.5
            } else {
                fraction.clamp(0.0, 1.0)
            };
            Progress::new(f).show(ui);
            if !label.is_empty() {
                ui.small(label);
            }
        }
        UiNode::CueReviewList {
            id,
            cues,
            selected_index,
            editable,
        } => {
            draw_cue_review_list(
                ui,
                id,
                ext_id,
                panel_id,
                cues,
                *selected_index,
                *editable,
                drafts,
                events,
            );
        }
        UiNode::LogView { lines, .. } => {
            egui::Frame::group(ui.style())
                .corner_radius(6.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(140.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in lines {
                                ui.monospace(line);
                            }
                        });
                });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_button_node(
    ui: &mut egui::Ui,
    ext_id: &str,
    panel_id: &str,
    id: &str,
    label: &str,
    primary: bool,
    enabled: bool,
    tooltip: Option<&str>,
    events: &mut Vec<UiEvent>,
    host_actions: &mut Vec<HostUiAction>,
) {
    let variant = if primary {
        Variant::PRIMARY
    } else {
        Variant::look(Emphasis::Ghost, Tone::Neutral)
    };
    let mut btn = Button::new(label.to_string()).variant(variant).enabled(enabled);
    if id == "browse_local_engine" || id == "browse_local_model" {
        btn = btn.icon(IconId::new("folder")).size(ControlSize::Sm);
    }
    let out = btn.show(ui);
    let clicked = out.clicked();
    out.response.on_hover_text(tooltip.unwrap_or(label));
    if clicked {
        if id == "browse_local_engine" {
            host_actions.push(HostUiAction::PickFile {
                ext_id: ext_id.to_string(),
                panel_id: panel_id.to_string(),
                target_field_id: "local_engine_path".to_string(),
                title: "Speech Engine Binary".to_string(),
                exts: vec!["exe".into(), "*".into()],
            });
        } else if id == "browse_local_model" {
            host_actions.push(HostUiAction::PickFile {
                ext_id: ext_id.to_string(),
                panel_id: panel_id.to_string(),
                target_field_id: "local_model_path".to_string(),
                title: "Whisper GGML Model".to_string(),
                exts: vec!["bin".into(), "*".into()],
            });
        } else if let Some(url) = id.strip_prefix("open_url:") {
            host_actions.push(HostUiAction::OpenUrl(url.to_string()));
        } else {
            events.push(UiEvent::ButtonClicked { id: id.to_string() });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cue_review_list(
    ui: &mut egui::Ui,
    id: &str,
    ext_id: &str,
    panel_id: &str,
    cues: &[filmcraft_extension_api::CueReviewItem],
    selected_index: Option<usize>,
    editable: bool,
    drafts: &mut std::collections::BTreeMap<String, String>,
    events: &mut Vec<UiEvent>,
) {
    if cues.is_empty() {
        ui.weak("No captions generated yet. Generate captions in the Generate tab first.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("cue_review", id))
        .max_height(320.0)
        .show(ui, |ui| {
            for cue in cues {
                let is_sel = selected_index == Some(cue.index);
                egui::Frame::group(ui.style())
                    .corner_radius(6.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(is_sel, format!("#{}", cue.index + 1))
                                .on_hover_text("Select caption cue")
                                .clicked()
                            {
                                events.push(UiEvent::CueAction {
                                    id: id.to_string(),
                                    index: cue.index,
                                    action: CueItemAction::Select,
                                });
                            }
                            let mut start = cue.start_seconds;
                            let mut end = cue.end_seconds;
                            let start_changed = editable
                                && ui
                                    .add(
                                        egui::DragValue::new(&mut start)
                                            .range(0.0..=end.max(0.0))
                                            .speed(0.05)
                                            .suffix("s"),
                                    )
                                    .on_hover_text("Cue start time in seconds")
                                    .changed();
                            ui.label("->");
                            let end_changed = editable
                                && ui
                                    .add(
                                        egui::DragValue::new(&mut end)
                                            .range(start..=86_400.0)
                                            .speed(0.05)
                                            .suffix("s"),
                                    )
                                    .on_hover_text("Cue end time in seconds")
                                    .changed();
                            if start_changed || end_changed {
                                events.push(UiEvent::CueTimingEdited {
                                    id: id.to_string(),
                                    index: cue.index,
                                    start_seconds: start,
                                    end_seconds: end.max(start + 0.1),
                                });
                            }
                            if let Some(sp) = &cue.speaker {
                                ui.weak(format!("[{sp}]"));
                            }
                            if ui
                                .small_button("Seek")
                                .on_hover_text("Move playhead to this caption")
                                .clicked()
                            {
                                events.push(UiEvent::CueAction {
                                    id: id.to_string(),
                                    index: cue.index,
                                    action: CueItemAction::Seek,
                                });
                            }
                            if editable {
                                if ui
                                    .small_button("Split")
                                    .on_hover_text("Split this caption in half")
                                    .clicked()
                                {
                                    events.push(UiEvent::CueAction {
                                        id: id.to_string(),
                                        index: cue.index,
                                        action: CueItemAction::Split,
                                    });
                                }
                                if ui
                                    .small_button("Merge")
                                    .on_hover_text("Merge with next caption")
                                    .clicked()
                                {
                                    events.push(UiEvent::CueAction {
                                        id: id.to_string(),
                                        index: cue.index,
                                        action: CueItemAction::MergeNext,
                                    });
                                }
                                if ui
                                    .small_button("Regen")
                                    .on_hover_text("Re-transcribe just this time slice")
                                    .clicked()
                                {
                                    events.push(UiEvent::CueAction {
                                        id: id.to_string(),
                                        index: cue.index,
                                        action: CueItemAction::Regenerate,
                                    });
                                }
                                if ui
                                    .small_button("Delete")
                                    .on_hover_text("Delete this caption cue")
                                    .clicked()
                                {
                                    events.push(UiEvent::CueAction {
                                        id: id.to_string(),
                                        index: cue.index,
                                        action: CueItemAction::Delete,
                                    });
                                }
                            }
                        });
                        let key = format!("{ext_id}:{panel_id}:{id}:cue:{}", cue.index);
                        let text_buf = drafts.entry(key).or_insert_with(|| cue.text.clone());
                        let resp = ui
                            .add_enabled(
                                editable,
                                egui::TextEdit::multiline(text_buf)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY),
                            )
                            .on_hover_text("Edit caption text");
                        if !resp.has_focus() && text_buf != &cue.text {
                            *text_buf = cue.text.clone();
                        }
                        if resp.changed() {
                            events.push(UiEvent::CueTextEdited {
                                id: id.to_string(),
                                index: cue.index,
                                text: text_buf.clone(),
                            });
                        }
                    });
            }
        });
}
