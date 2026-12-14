//! Installed extensions view inside the native Extensions Manager panel.

use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{ControlSize, Variant};
use craft::ui::buttons::Button;
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::display::{Badge, BadgeShape};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use filmcraft_extension_api::{ExtensionManifest, PermissionRisk, SettingDef, SettingKind};
use filmcraft_extensions::{
    CompatibilityState, InstallSource, InstalledExtension, RuntimeStatus,
};
use serde_json::{Map, Value, json};

use super::{
    InstalledFilter, UiAction, draw_extension_icon, extension_file_icon, split_master_detail,
};
use crate::FilmcraftApp;

pub(super) fn draw(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    actions: &mut Vec<UiAction>,
) {
    // Search + status filter strip across top
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        let search_w = (ui.available_width() - 250.0).clamp(140.0, 340.0);
        let search_resp = ui.add(
            egui::TextEdit::singleline(&mut app.ui.extensions.search)
                .desired_width(search_w)
                .hint_text("Search installed extensions..."),
        );
        search_resp.on_hover_text("Filter installed extensions by name, publisher, or description");

        for (f, label, tip) in [
            (InstalledFilter::All, "All", "Show all installed extensions"),
            (InstalledFilter::Enabled, "Enabled", "Show only enabled extensions"),
            (InstalledFilter::Disabled, "Disabled", "Show only disabled extensions"),
        ] {
            if Button::new(label)
                .variant(if app.ui.extensions.filter == f {
                    Variant::PRIMARY
                } else {
                    Variant::look(Emphasis::Ghost, Tone::Neutral)
                })
                .size(ControlSize::Sm)
                .tooltip(tip)
                .automation_key(format!("ext.installed.filter.{label}"))
                .show(ui)
                .clicked()
            {
                app.ui.extensions.filter = f;
            }
        }
    });
    ui.add_space(8.0);

    let total_installed = app.session.extensions.store.list().len();
    if total_installed == 0 {
        draw_no_extensions_empty(ui, actions);
        return;
    }

    let q_lower = app.ui.extensions.search.trim().to_ascii_lowercase();
    let filter = app.ui.extensions.filter;
    let mut items: Vec<InstalledExtension> = app
        .session
        .extensions
        .store
        .list()
        .into_iter()
        .filter(|ext| match filter {
            InstalledFilter::All => true,
            InstalledFilter::Enabled => ext.enabled,
            InstalledFilter::Disabled => !ext.enabled,
        })
        .filter(|ext| {
            q_lower.is_empty()
                || ext.manifest.name.to_ascii_lowercase().contains(&q_lower)
                || ext.manifest.developer.name.to_ascii_lowercase().contains(&q_lower)
                || ext.manifest.description.to_ascii_lowercase().contains(&q_lower)
        })
        .cloned()
        .collect();
    items.sort_by(|a, b| {
        a.manifest
            .name
            .to_ascii_lowercase()
            .cmp(&b.manifest.name.to_ascii_lowercase())
            .then_with(|| a.manifest.id.cmp(&b.manifest.id))
    });

    if items.is_empty() {
        draw_filtered_empty(app, ui);
        return;
    }

    if app
        .ui
        .extensions
        .selected_id
        .as_deref()
        .is_none_or(|id| !items.iter().any(|e| e.manifest.id == id))
    {
        app.ui.extensions.selected_id = items.first().map(|e| e.manifest.id.clone());
    }
    let selected_id = app.ui.extensions.selected_id.clone();
    let selected_ext = selected_id
        .as_deref()
        .and_then(|id| items.iter().find(|e| e.manifest.id == id))
        .cloned();

    let reg_updates: Vec<Option<String>> = items
        .iter()
        .map(|ext| {
            app.session
                .extensions
                .registry
                .check_update(&ext.manifest.id, &ext.manifest.version)
                .map(|u| u.manifest.version.clone())
        })
        .collect();

    let mut narrow_detail_open = app.ui.extensions.narrow_detail_open;
    let mut state = (app, actions);
    split_master_detail(
        ui,
        "ext_installed",
        &mut narrow_detail_open,
        &mut state,
        |ui, (app, actions), narrow_open| {
            ui.small(if items.len() == 1 {
                "1 extension".to_string()
            } else {
                format!("{} extensions", items.len())
            });
            ui.add_space(4.0);
            for (idx, ext) in items.iter().enumerate() {
                let is_sel = app.ui.extensions.selected_id.as_deref() == Some(ext.manifest.id.as_str());
                let upd = reg_updates.get(idx).and_then(|u| u.as_deref());
                draw_installed_row(
                    ui,
                    ext,
                    is_sel,
                    upd,
                    &mut app.ui.extensions.selected_id,
                    narrow_open,
                    actions,
                );
                ui.add_space(4.0);
            }
        },
        |ui, (app, actions)| {
            if let Some(ext) = selected_ext {
                draw_installed_details(app, ui, &ext, actions);
            } else {
                draw_no_selection_empty(ui);
            }
        },
    );
    state.0.ui.extensions.narrow_detail_open = narrow_detail_open;
}

fn draw_no_extensions_empty(ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
    ui.add_space(24.0);
    egui::Frame::group(ui.style())
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.strong("No extensions installed");
                ui.add_space(4.0);
                ui.weak("Browse verified extensions in Discover and Marketplace, or install a local .fcex package.");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new("Browse Discover and Marketplace")
                        .variant(Variant::PRIMARY)
                        .tooltip("Open the Discover and Marketplace view")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::SwitchToDiscover);
                    }
                    if Button::new("Install .fcex...")
                        .icon(IconId::new("plus"))
                        .tooltip("Install an extension from a .fcex file")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::OpenInstallDialog);
                    }
                });
            });
        });
}

fn draw_filtered_empty(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    ui.add_space(24.0);
    egui::Frame::group(ui.style())
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.strong("No matching installed extensions");
                ui.add_space(4.0);
                ui.weak("Try clearing your search query or switching the status filter.");
                ui.add_space(8.0);
                if Button::new("Reset Filters")
                    .size(ControlSize::Sm)
                    .tooltip("Clear search text and show all installed extensions")
                    .show(ui)
                    .clicked()
                {
                    app.ui.extensions.search.clear();
                    app.ui.extensions.filter = InstalledFilter::All;
                }
            });
        });
}

fn draw_no_selection_empty(ui: &mut egui::Ui) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.strong("Select an extension");
        ui.weak("Choose an extension on the left to view its details, permissions, and settings.");
    });
}

fn status_summary(ext: &InstalledExtension) -> (&'static str, egui::Color32) {
    if !ext.is_compatible() {
        ("Incompatible", egui::Color32::from_rgb(228, 92, 92))
    } else if !ext.enabled {
        ("Disabled", egui::Color32::from_rgb(132, 138, 148))
    } else {
        match &ext.runtime_status {
            RuntimeStatus::Running => ("Running", egui::Color32::from_rgb(76, 196, 118)),
            RuntimeStatus::Stopped => ("Ready", egui::Color32::from_rgb(76, 196, 118)),
            RuntimeStatus::Faulted { .. } => ("Faulted", egui::Color32::from_rgb(228, 92, 92)),
        }
    }
}

fn draw_installed_row(
    ui: &mut egui::Ui,
    ext: &InstalledExtension,
    is_sel: bool,
    upd_ver: Option<&str>,
    selected_id: &mut Option<String>,
    narrow_detail_open: &mut bool,
    actions: &mut Vec<UiAction>,
) {
    let m = &ext.manifest;
    let (status_label, dot_color) = status_summary(ext);
    let fill = if is_sel {
        ui.visuals().selection.bg_fill
    } else {
        ui.visuals().faint_bg_color
    };
    let stroke = if is_sel {
        ui.visuals().selection.stroke
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };

    let row_resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 8))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(160.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                draw_extension_icon(ui, Some(ext), None, 22.0);

                // Right-aligned toggle switch so the name column can truncate smoothly.
                let mut switch_changed_to: Option<bool> = None;
                let mut row_clicked = false;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let toggle_out = Switch::new(Bind::given(ext.enabled))
                        .enabled(ext.is_compatible())
                        .automation_key(format!("ext.installed.toggle.{}", m.id))
                        .show(ui);
                    if let Some(new_val) = toggle_out.events.last().and_then(|ev| ev.value().copied())
                        && new_val != ext.enabled
                    {
                        switch_changed_to = Some(new_val);
                    }
                    toggle_out.response.on_hover_text(if ext.enabled {
                        format!("Disable {}", m.name)
                    } else {
                        format!("Enable {}", m.name)
                    });

                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name_text = if is_sel {
                            egui::RichText::new(&m.name)
                                .strong()
                                .color(ui.visuals().strong_text_color())
                        } else {
                            egui::RichText::new(&m.name).strong()
                        };
                        let name_resp = ui.add(
                            egui::Label::new(name_text)
                                .truncate()
                                .sense(egui::Sense::click()),
                        );
                        if name_resp.clicked() {
                            row_clicked = true;
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.small(format!("v{}", m.version));
                            let (dot_rect, dot_resp) =
                                ui.allocate_exact_size(egui::vec2(8.0, 10.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);
                            dot_resp.on_hover_text(format!("Status: {status_label}"));
                            ui.small(status_label);
                            if let Some(v) = upd_ver {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    egui::RichText::new(format!("Update v{v}")).small(),
                                );
                            }
                        });
                    });
                });

                if let Some(next_en) = switch_changed_to {
                    actions.push(UiAction::Enable(m.id.clone(), next_en));
                } else if row_clicked {
                    *selected_id = Some(m.id.clone());
                    *narrow_detail_open = true;
                }
            });
        });

    let click_resp = row_resp
        .response
        .interact(egui::Sense::click())
        .on_hover_text(format!("Select {} to view details", m.name));
    if click_resp.clicked() {
        *selected_id = Some(m.id.clone());
        *narrow_detail_open = true;
    }
}

fn draw_installed_details(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    ext: &InstalledExtension,
    actions: &mut Vec<UiAction>,
) {
    let m = &ext.manifest;
    let (status_label, dot_color) = status_summary(ext);
    let verified = m.developer.verified;
    let update_opt = app
        .session
        .extensions
        .registry
        .check_update(&m.id, &m.version)
        .map(|u| u.manifest.version.clone());

    // Header: large extension name + compact tags
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
        draw_extension_icon(ui, Some(ext), None, 40.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.heading(egui::RichText::new(&m.name).strong());
                if verified {
                    Badge::new("Verified")
                        .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                        .shape(BadgeShape::Tag)
                        .tooltip("Verified FilmCraft extension publisher")
                        .show(ui);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                Badge::new(format!("v{}", m.version))
                    .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                    .shape(BadgeShape::Tag)
                    .show(ui);
                Badge::new(m.developer.name.clone())
                    .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                    .shape(BadgeShape::Tag)
                    .tooltip(format!("Extension ID: {}", m.id))
                    .show(ui);
                Badge::new(m.license.clone())
                    .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                    .shape(BadgeShape::Tag)
                    .tooltip("Software license")
                    .show(ui);
                Badge::new(if ext.is_compatible() {
                    format!("API {}+", m.api_version.min)
                } else {
                    "Incompatible API".to_string()
                })
                .variant(if ext.is_compatible() {
                    Variant::look(Emphasis::Soft, Tone::Neutral)
                } else {
                    Variant::look(Emphasis::Soft, Tone::Bad)
                })
                .shape(BadgeShape::Tag)
                .show(ui);

                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 4.0, dot_color);
                ui.small(status_label);
            });
        });
    });

    if let CompatibilityState::Incompatible { reason } = &ext.compatibility {
        ui.add_space(8.0);
        Notice::new(Tone::Bad, format!("Incompatible with this version of FilmCraft: {reason}"))
            .layout(NoticeLayout::Inline)
            .show(ui);
    } else if let RuntimeStatus::Faulted { reason } = &ext.runtime_status {
        ui.add_space(8.0);
        Notice::new(Tone::Bad, format!("Extension process stopped safely (editor unaffected): {reason}"))
            .layout(NoticeLayout::Inline)
            .show(ui);
    }

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(8.0);

    // Description
    ui.strong("Overview");
    ui.add_space(4.0);
    ui.label(&m.description);

    // Features
    if !m.features.is_empty() {
        ui.add_space(12.0);
        ui.strong("Features");
        ui.add_space(4.0);
        for feat in &m.features {
            ui.horizontal_wrapped(|ui| {
                ui.weak("-");
                ui.label(feat);
            });
        }
    }

    // Source & Links (concise single metadata line)
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        let src_text = match &ext.source {
            InstallSource::Package { file_name } => format!("Source: Package ({file_name})"),
            InstallSource::LocalDev { source_path } => format!("Source: Dev folder ({source_path})"),
            InstallSource::Registry { .. } => "Source: Discover and Marketplace".to_string(),
        };
        ui.small(src_text);
        if let Some(hp) = m.homepage.as_deref().or(m.developer.url.as_deref()) {
            ui.hyperlink_to("Website", hp).on_hover_text(hp);
        }
        if let Some(repo) = m.repository.as_deref() {
            ui.hyperlink_to("Source Code", repo).on_hover_text(repo);
        }
    });

    // Screenshots preview area
    if !m.screenshots.is_empty() {
        ui.add_space(12.0);
        ui.strong("Screenshots");
        ui.add_space(4.0);
        for sc in &m.screenshots {
            if let Some(tex) =
                extension_file_icon(ui.ctx(), &m.id, &m.version, &ext.install_dir, Some(&sc.path))
            {
                let max_w = (ui.available_width() - 16.0).clamp(160.0, 420.0);
                let orig = tex.size_vec2();
                let scale = if orig.x > 0.0 { (max_w / orig.x).min(1.0) } else { 1.0 };
                ui.add(egui::Image::new((tex.id(), orig * scale)).corner_radius(6.0));
            }
            if !sc.caption.is_empty() {
                ui.small(&sc.caption);
            }
            ui.add_space(4.0);
        }
    }

    // Collapsible Permissions & Settings so primary actions stay unobstructed
    ui.add_space(12.0);
    let perm_title = if ext.has_pending_permissions() {
        format!("Permissions ({} requested - review needed)", m.permissions.len())
    } else {
        format!("Permissions ({})", m.permissions.len())
    };
    egui::CollapsingHeader::new(perm_title)
        .default_open(ext.has_pending_permissions())
        .show(ui, |ui| {
            if m.permissions.is_empty() {
                ui.weak("No special permissions requested.");
            } else {
                if ext.has_pending_permissions()
                    && Button::new("Grant All Requested")
                        .size(ControlSize::Sm)
                        .tooltip("Approve every permission declared in the manifest")
                        .show(ui)
                        .clicked()
                {
                    actions.push(UiAction::GrantAll(m.id.clone()));
                }
                for perm in &m.permissions {
                    let mut granted = ext.granted_permissions.iter().any(|g| g.grants(perm));
                    let risk_tag = match perm.risk() {
                        PermissionRisk::Low => "Low",
                        PermissionRisk::Medium => "Medium",
                        PermissionRisk::High => "High",
                    };
                    if ui
                        .checkbox(&mut granted, format!("[{risk_tag}] {}", perm.title()))
                        .on_hover_text(perm.description())
                        .changed()
                    {
                        actions.push(UiAction::SetPermission {
                            id: m.id.clone(),
                            perm: perm.clone(),
                            granted,
                        });
                    }
                }
            }
        });

    if !m.settings.is_empty() {
        egui::CollapsingHeader::new("Extension Settings")
            .default_open(false)
            .show(ui, |ui| {
                draw_extension_settings(app, ui, m, actions);
            });
    }

    // Primary action buttons grouped cleanly at bottom of details pane
    ui.add_space(16.0);
    ui.separator();
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        if let Some(p) = m.panels.first()
            && Button::new(format!("Open {}", p.title))
                .variant(Variant::PRIMARY)
                .enabled(ext.enabled && ext.is_compatible())
                .tooltip(format!("Open the {} panel", p.title))
                .automation_key("ext.installed.open")
                .show(ui)
                .clicked()
        {
            actions.push(UiAction::OpenPanel {
                ext_id: m.id.clone(),
                panel_id: p.id.clone(),
                title: p.title.clone(),
            });
        }

        if Button::new(if ext.enabled { "Disable" } else { "Enable" })
            .enabled(ext.is_compatible())
            .tooltip(if ext.enabled {
                "Disable this extension and close its open panels"
            } else {
                "Enable this extension"
            })
            .automation_key("ext.installed.toggleBtn")
            .show(ui)
            .clicked()
        {
            actions.push(UiAction::Enable(m.id.clone(), !ext.enabled));
        }

        if ext.enabled
            && ext.is_compatible()
            && Button::new("Restart Process")
                .tooltip("Restart the isolated background extension process")
                .automation_key("ext.installed.restart")
                .show(ui)
                .clicked()
        {
            actions.push(UiAction::Restart(m.id.clone()));
        }

        if let Some(upd) = update_opt
            && Button::new(format!("Update to v{upd}"))
                .variant(Variant::PRIMARY)
                .tooltip(format!("Update {} to version {upd}", m.name))
                .show(ui)
                .clicked()
        {
            actions.push(UiAction::Update(m.id.clone()));
        }

        if Button::new("Uninstall")
            .variant(Variant::look(Emphasis::Ghost, Tone::Bad))
            .tooltip(format!("Uninstall {} from FilmCraft", m.name))
            .automation_key("ext.installed.uninstall")
            .show(ui)
            .clicked()
        {
            actions.push(UiAction::PromptUninstall {
                id: m.id.clone(),
                name: m.name.clone(),
            });
        }
    });
}

fn draw_extension_settings(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    manifest: &ExtensionManifest,
    actions: &mut Vec<UiAction>,
) {
    let draft = app
        .ui
        .extensions
        .settings_drafts
        .entry(manifest.id.clone())
        .or_insert_with(|| {
            app.session
                .extensions
                .store
                .load_settings(&manifest.id)
                .unwrap_or_else(|_| json!({}))
        });
    if !draft.is_object() {
        *draft = Value::Object(Map::new());
    }
    let Some(obj) = draft.as_object_mut() else {
        return;
    };
    for def in &manifest.settings {
        draw_setting_control(ui, obj, def);
        ui.add_space(4.0);
    }
    ui.add_space(4.0);
    if Button::new("Save Settings")
        .variant(Variant::PRIMARY)
        .size(ControlSize::Sm)
        .tooltip("Save extension preferences to disk")
        .show(ui)
        .clicked()
    {
        actions.push(UiAction::SaveSettings(manifest.id.clone(), draft.clone()));
    }
}

fn draw_setting_control(ui: &mut egui::Ui, obj: &mut Map<String, Value>, def: &SettingDef) {
    let entry = obj.entry(def.key.clone()).or_insert_with(|| def.default.clone());
    match &def.kind {
        SettingKind::Bool => {
            let mut v = entry.as_bool().unwrap_or(false);
            if ui
                .checkbox(&mut v, &def.label)
                .on_hover_text(&def.description)
                .changed()
            {
                *entry = Value::Bool(v);
            }
        }
        SettingKind::Text => {
            let mut s = entry.as_str().unwrap_or("").to_string();
            ui.horizontal(|ui| {
                ui.label(&def.label).on_hover_text(&def.description);
                if ui
                    .text_edit_singleline(&mut s)
                    .on_hover_text(&def.description)
                    .changed()
                {
                    *entry = Value::String(s);
                }
            });
        }
        SettingKind::Number => {
            let mut n = entry.as_f64().unwrap_or(0.0);
            ui.horizontal(|ui| {
                ui.label(&def.label).on_hover_text(&def.description);
                if ui
                    .add(egui::DragValue::new(&mut n).speed(0.1))
                    .on_hover_text(&def.description)
                    .changed()
                {
                    *entry = json!(n);
                }
            });
        }
        SettingKind::Choice { options } => {
            let prev = entry.as_str().unwrap_or("").to_string();
            let mut cur = prev.clone();
            let items: Vec<_> = options
                .iter()
                .map(|o| Entry::new(o.clone(), o.clone()))
                .collect();
            ui.horizontal(|ui| {
                ui.label(&def.label).on_hover_text(&def.description);
                Select::new(def.label.clone(), Bind::bound(&mut cur), &items)
                    .tooltip(def.description.clone())
                    .show(ui);
            });
            if cur != prev {
                *entry = Value::String(cur);
            }
        }
    }
}
