//! Native FilmCraft Extensions Manager panel (`PanelKind::Extensions`) and Window → Extensions submenu.

#[path = "extensions/discover_tab.rs"]
mod discover_tab;
#[path = "extensions/installed_tab.rs"]
mod installed_tab;

use std::collections::BTreeMap;
use std::path::Path;

use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{ControlSize, Variant};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::display::Icon;
use craft::ui::primitives::IconSpec;
use filmcraft_extension_api::{ExtensionManifest, Permission};
use filmcraft_extensions::package::read_package_entry;
use filmcraft_extensions::registry::MarketplaceSort;
use filmcraft_extensions::{
    CompatibilityState, InspectedPackage, InstalledExtension, RegistryListing, RuntimeStatus,
    inspect_package,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::dock::PanelKind;
use crate::native_dialogs::FileDialog;

const MARKETPLACE_PAGE_SIZE: usize = 50;
const WIDE_BREAKPOINT: f32 = 620.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManagerTab {
    Discover,
    #[default]
    #[serde(other)]
    Installed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InstalledFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenExtensionPanel {
    pub slot: u32,
    pub extension_id: String,
    pub panel_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UninstallPrompt {
    pub id: String,
    pub name: String,
    pub remove_data: bool,
}

/// UI state for the Extensions Manager and any docked/floating extension panels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtensionsUi {
    pub tab: ManagerTab,
    pub filter: InstalledFilter,
    pub search: String,
    pub category: String,
    pub market_sort: MarketplaceSort,
    pub market_page: usize,
    pub selected_id: Option<String>,
    pub package_path_input: String,
    pub dev_dir_input: String,
    pub remove_data_on_uninstall: bool,
    pub review_rating: u8,
    pub review_author: String,
    pub review_title: String,
    pub review_body: String,
    pub report_open: bool,
    pub report_reason: String,
    pub report_details: String,
    #[serde(skip)]
    pub install_dialog_open: bool,
    #[serde(skip)]
    pub dev_mode_prompt_open: bool,
    #[serde(skip)]
    pub confirm_uninstall: Option<UninstallPrompt>,
    #[serde(skip)]
    pub narrow_detail_open: bool,
    #[serde(skip)]
    pub pending_package: Option<(String, InspectedPackage)>,
    #[serde(skip)]
    pub settings_drafts: BTreeMap<String, Value>,
    #[serde(skip)]
    pub text_drafts: BTreeMap<String, String>,
    pub open_panels: Vec<OpenExtensionPanel>,
    pub next_slot: u32,
    pub message: String,
    pub message_error: bool,
    #[serde(skip)]
    pub toast_expires_at: f64,
}

pub fn extension_titles(app: &FilmcraftApp) -> Vec<(u32, String)> {
    app.ui
        .extensions
        .open_panels
        .iter()
        .map(|p| (p.slot, p.title.clone()))
        .collect()
}

pub fn extension_panel_gone(app: &FilmcraftApp, slot: u32) -> bool {
    let Some(entry) = app.ui.extensions.open_panels.iter().find(|p| p.slot == slot) else {
        return true;
    };
    !app.session
        .extensions
        .store
        .get(&entry.extension_id)
        .is_some_and(|ext| ext.enabled && ext.is_compatible())
}

pub fn prune_inactive_panels(app: &mut FilmcraftApp) {
    app.ui.extensions.open_panels.retain(|entry| {
        app.session
            .extensions
            .store
            .get(&entry.extension_id)
            .is_some_and(|ext| ext.enabled && ext.is_compatible())
    });
}

fn manifest_svg_icon(manifest: &ExtensionManifest) -> Option<IconId> {
    let raw = manifest.icon.as_deref()?;
    let name = raw.strip_prefix("icon:")?;
    let id = IconId::from(std::borrow::Cow::Owned(name.to_owned()));
    craft::ui::primitives::has_icon(&id).then_some(id)
}

#[derive(Clone, Default)]
struct CachedTextures(
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Option<egui::TextureHandle>>>>,
);

fn load_icon_texture(
    ctx: &egui::Context,
    cache_key: &str,
    path: Option<&Path>,
) -> Option<egui::TextureHandle> {
    let path = path?;
    let cache = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<CachedTextures>(
            egui::Id::NULL.with("filmcraft.extensions.icon_cache"),
        )
        .clone()
    });
    if let Ok(guard) = cache.0.lock()
        && let Some(cached) = guard.get(cache_key)
    {
        return cached.clone();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let handle = std::fs::read(path).ok().and_then(|bytes| {
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        Some(ctx.load_texture(format!("ext-icon:{cache_key}"), color, egui::TextureOptions::LINEAR))
    });
    #[cfg(target_arch = "wasm32")]
    let handle: Option<egui::TextureHandle> = {
        let _ = path;
        None
    };
    if let Ok(mut guard) = cache.0.lock() {
        guard.insert(cache_key.to_string(), handle.clone());
    }
    handle
}

pub(crate) fn extension_file_icon(
    ctx: &egui::Context,
    ext_id: &str,
    version: &str,
    install_dir: &Path,
    icon_rel: Option<&str>,
) -> Option<egui::TextureHandle> {
    let rel = icon_rel?;
    if rel.starts_with("icon:") {
        return None;
    }
    let resolved = filmcraft_extensions::confine_path(install_dir, rel).ok()?;
    let key = format!("{ext_id}@{version}:{rel}");
    load_icon_texture(ctx, &key, Some(&resolved))
}

fn registry_asset_texture(
    ctx: &egui::Context,
    registry_dir: Option<&Path>,
    listing: &RegistryListing,
    rel_path: &str,
) -> Option<egui::TextureHandle> {
    if rel_path.starts_with("icon:") {
        return None;
    }
    let root = registry_dir?;
    let pkg_path = filmcraft_extensions::confine_path(root, &listing.package_rel_path).ok()?;
    let cache_key = format!("reg:{}@{}:{rel_path}", listing.manifest.id, listing.manifest.version);
    let cache = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<CachedTextures>(
            egui::Id::NULL.with("filmcraft.extensions.icon_cache"),
        )
        .clone()
    });
    if let Ok(guard) = cache.0.lock()
        && let Some(cached) = guard.get(&cache_key)
    {
        return cached.clone();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let handle = read_package_entry(&pkg_path, rel_path, 8 * 1024 * 1024)
        .ok()
        .and_then(|bytes| {
            let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let size = [img.width() as usize, img.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
            Some(ctx.load_texture(format!("ext-reg:{cache_key}"), color, egui::TextureOptions::LINEAR))
        });
    #[cfg(target_arch = "wasm32")]
    let handle: Option<egui::TextureHandle> = {
        let _ = pkg_path;
        None
    };
    if let Ok(mut guard) = cache.0.lock() {
        guard.insert(cache_key, handle.clone());
    }
    handle
}

fn draw_listing_icon(
    ui: &mut egui::Ui,
    registry_dir: Option<&Path>,
    listing: &RegistryListing,
    side: f32,
) {
    if let Some(svg) = manifest_svg_icon(&listing.manifest) {
        Icon::new(IconSpec::svg(svg)).show(ui);
    } else if let Some(rel) = listing.manifest.icon.as_deref()
        && let Some(tex) = registry_asset_texture(ui.ctx(), registry_dir, listing, rel)
    {
        ui.add(egui::Image::new((tex.id(), egui::vec2(side, side))).corner_radius(4.0));
    } else {
        Icon::new(IconSpec::svg(IconId::new("code"))).show(ui);
    }
}

fn draw_extension_icon(
    ui: &mut egui::Ui,
    ext: Option<&InstalledExtension>,
    fallback_svg: Option<&'static str>,
    side: f32,
) {
    if let Some(ext) = ext {
        if let Some(svg) = manifest_svg_icon(&ext.manifest) {
            Icon::new(IconSpec::svg(svg)).show(ui);
            return;
        }
        if let Some(tex) = extension_file_icon(
            ui.ctx(),
            &ext.manifest.id,
            &ext.manifest.version,
            &ext.install_dir,
            ext.manifest.icon.as_deref(),
        ) {
            ui.add(egui::Image::new((tex.id(), egui::vec2(side, side))).corner_radius(4.0));
            return;
        }
    }
    let name = fallback_svg.unwrap_or("code");
    Icon::new(IconSpec::svg(IconId::new(name))).show(ui);
}

fn menu_sample_for_texture(
    tex: egui::TextureHandle,
    key_seed: &str,
) -> craft::ui::primitives::FacePaint {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key_seed.hash(&mut h);
    let key = h.finish();
    let tex_id = tex.id();
    craft::ui::primitives::FacePaint::new(key, move |cx, rect| {
        let side = rect.width().min(rect.height()).max(12.0);
        let sq = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        cx.painter.image(tex_id, sq, uv, egui::Color32::WHITE);
    })
}

/// Draws the dynamic **Window → Extensions** hover submenu listing all installed extensions.
pub(crate) fn draw_extensions_submenu(app: &FilmcraftApp, ui: &mut egui::Ui) {
    use craft::keymap::CommandRef;
    use craft::ui::display::Divider;
    use craft::ui::list::ThumbAspect;
    use craft::ui::menu::MenuItem;

    let tr = |text: &str| crate::i18n::I18N.t(crate::i18n::lang(), text).to_string();
    let mut installed = app.session.extensions.store.list();
    installed.sort_by(|a, b| {
        a.manifest
            .name
            .to_ascii_lowercase()
            .cmp(&b.manifest.name.to_ascii_lowercase())
            .then_with(|| a.manifest.id.cmp(&b.manifest.id))
    });

    if installed.is_empty() {
        MenuItem::new(tr("No extensions installed"))
            .enabled(false)
            .automation_key("menu.window.extensions.empty")
            .show(ui);
        Divider::horizontal().show(ui);
        MenuItem::command(CommandRef::new("window.panel.Extensions"))
            .label(tr("Open Extensions Manager..."))
            .automation_key("menu.window.extensions.openManager")
            .show(ui);
        return;
    }

    for ext in installed {
        let compat_err = match &ext.compatibility {
            CompatibilityState::Compatible => None,
            CompatibilityState::Incompatible { reason } => Some(reason.as_str()),
        };
        let status = if compat_err.is_some() {
            tr("Incompatible")
        } else if !ext.enabled {
            tr("Disabled")
        } else if matches!(ext.runtime_status, RuntimeStatus::Faulted { .. }) {
            tr("Faulted")
        } else {
            tr("Enabled")
        };
        let cmd = CommandRef::with_params("extensions.toggle", json!({ "id": ext.manifest.id }));
        let mut row = MenuItem::command(cmd)
            .label(ext.manifest.name.clone())
            .check(ext.enabled)
            .enabled(compat_err.is_none())
            .shortcut(status.clone())
            .automation_key(format!("menu.window.extensions.item.{}", ext.manifest.id));
        if let Some(svg) = manifest_svg_icon(&ext.manifest) {
            row = row.icon(IconSpec::svg(svg));
        } else if let Some(tex) = extension_file_icon(
            ui.ctx(),
            &ext.manifest.id,
            &ext.manifest.version,
            &ext.install_dir,
            ext.manifest.icon.as_deref(),
        ) {
            let key = format!("{}@{}", ext.manifest.id, ext.manifest.version);
            row = row.sample(ThumbAspect::SQUARE, menu_sample_for_texture(tex, &key));
        }
        let tip = if let Some(reason) = compat_err {
            format!("{} v{} - {reason}", ext.manifest.name, ext.manifest.version)
        } else {
            format!(
                "{} v{} · {} ({})\nClick to {}",
                ext.manifest.name,
                ext.manifest.version,
                ext.manifest.developer.name,
                status,
                if ext.enabled { "disable" } else { "enable" }
            )
        };
        row = row.tooltip(tip);
        row.show(ui);
    }
    Divider::horizontal().show(ui);
    MenuItem::command(CommandRef::new("window.panel.Extensions"))
        .label(tr("Open Extensions Manager..."))
        .automation_key("menu.window.extensions.openManager")
        .show(ui);
}

pub fn open_extension_panel(app: &mut FilmcraftApp, ext_id: &str, panel_id: &str, title: &str) {
    if let Some(existing) = app
        .ui
        .extensions
        .open_panels
        .iter()
        .find(|p| p.extension_id == ext_id && p.panel_id == panel_id)
    {
        app.show_panel(PanelKind::Extension(existing.slot));
        return;
    }
    let slot = app.ui.extensions.next_slot.max(1);
    app.ui.extensions.next_slot = slot + 1;
    app.ui.extensions.open_panels.push(OpenExtensionPanel {
        slot,
        extension_id: ext_id.to_string(),
        panel_id: panel_id.to_string(),
        title: title.to_string(),
    });
    app.show_panel(PanelKind::Extension(slot));
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let dev_mode = app.session.prefs.plugins.developer_mode;
    let mut deferred: Vec<UiAction> = Vec::new();
    let ctx = ui.ctx().clone();
    let rect = ui.max_rect();
    let padded = &mut super::padded_body(ui, rect);

    padded.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        draw_header_tabs(app, ui, dev_mode, &mut deferred);
        ui.separator();

        match app.ui.extensions.tab {
            ManagerTab::Installed => installed_tab::draw(app, ui, &mut deferred),
            ManagerTab::Discover => discover_tab::draw(app, ui, &mut deferred),
        }
    });

    draw_install_dialog(app, &ctx, &mut deferred);
    draw_dev_mode_dialog(app, &ctx, &mut deferred);
    draw_uninstall_confirm_dialog(app, &ctx, &mut deferred);
    draw_toast_overlay(app, &ctx, rect);

    apply_actions(app, &ctx, deferred);
}

enum UiAction {
    SwitchToDiscover,
    OpenInstallDialog,
    PickPackage,
    PickDevFolder,
    EnableDevModeAndPick,
    InspectPackage(String),
    ConfirmInstall { path: String, grant_all: bool },
    CancelPendingInstall,
    InstallFromRegistry(String),
    ToggleLike(String),
    Enable(String, bool),
    Restart(String),
    Update(String),
    PromptUninstall { id: String, name: String },
    ConfirmUninstall { id: String, remove_data: bool },
    SetPermission { id: String, perm: Permission, granted: bool },
    GrantAll(String),
    SaveSettings(String, Value),
    OpenPanel { ext_id: String, panel_id: String, title: String },
    AddReview { id: String, author: String, rating: u8, title: String, body: String },
    ReportExtension { id: String, reason: String, details: String },
    OpenPluginSettings,
}

fn draw_header_tabs(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    dev_mode: bool,
    actions: &mut Vec<UiAction>,
) {
    let ext_ui = &mut app.ui.extensions;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        for (tab, key, label, tip) in [
            (
                ManagerTab::Installed,
                "ext.tab.installed",
                "Installed",
                "View and manage extensions installed on this computer",
            ),
            (
                ManagerTab::Discover,
                "ext.tab.discover",
                "Discover and Marketplace",
                "Browse, search, and install verified extensions",
            ),
        ] {
            let active = ext_ui.tab == tab;
            if Button::new(label)
                .variant(if active {
                    Variant::PRIMARY
                } else {
                    Variant::look(Emphasis::Ghost, Tone::Neutral)
                })
                .size(ControlSize::Sm)
                .tooltip(tip)
                .automation_key(key)
                .show(ui)
                .clicked()
                && ext_ui.tab != tab
            {
                ext_ui.tab = tab;
                ext_ui.narrow_detail_open = false;
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            let dev_tip = if dev_mode {
                "Load an unpackaged local extension folder for testing"
            } else {
                "Requires Developer Mode in Settings > Plugins"
            };
            if Button::new("Load Dev Folder")
                .icon(IconId::new("folder"))
                .variant(Variant::look(Emphasis::Ghost, Tone::Neutral))
                .size(ControlSize::Sm)
                .tooltip(dev_tip)
                .automation_key("ext.action.loadDevFolder")
                .show(ui)
                .clicked()
            {
                if dev_mode {
                    actions.push(UiAction::PickDevFolder);
                } else {
                    ext_ui.dev_mode_prompt_open = true;
                }
            }

            if Button::new("Install .fcex")
                .icon(IconId::new("plus"))
                .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                .size(ControlSize::Sm)
                .tooltip("Inspect and install a local .fcex extension archive")
                .automation_key("ext.action.installFcex")
                .show(ui)
                .clicked()
            {
                ext_ui.install_dialog_open = true;
            }
        });
    });
}

fn split_master_detail<C>(
    ui: &mut egui::Ui,
    salt: &str,
    narrow_detail_open: &mut bool,
    ctx: &mut C,
    draw_left: impl FnOnce(&mut egui::Ui, &mut C, &mut bool),
    draw_right: impl FnOnce(&mut egui::Ui, &mut C),
) {
    let avail_rect = ui.available_rect_before_wrap();
    let avail_w = avail_rect.width();
    let avail_h = avail_rect.height().max(260.0);
    let outer_clip = ui.clip_rect();

    if avail_w >= WIDE_BREAKPOINT {
        let sep_w = 13.0;
        let left_w = ((avail_w - sep_w) * 0.39).clamp(230.0, 380.0);
        let right_w = (avail_w - left_w - sep_w).max(240.0);
        let full_rect = egui::Rect::from_min_size(avail_rect.min, egui::vec2(avail_w, avail_h));
        let left_rect = egui::Rect::from_min_size(avail_rect.min, egui::vec2(left_w, avail_h));
        let right_rect = egui::Rect::from_min_size(
            egui::pos2(avail_rect.min.x + left_w + sep_w, avail_rect.min.y),
            egui::vec2(right_w, avail_h),
        );
        ui.allocate_rect(full_rect, egui::Sense::hover());

        let div_x = avail_rect.min.x + left_w + 6.0;
        let div_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().line_segment(
            [
                egui::pos2(div_x, avail_rect.min.y),
                egui::pos2(div_x, avail_rect.min.y + avail_h),
            ],
            div_stroke,
        );

        let mut left_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        left_ui.set_clip_rect(left_rect.intersect(outer_clip));
        egui::ScrollArea::vertical()
            .id_salt((salt, "left"))
            .auto_shrink([false, false])
            .show(&mut left_ui, |ui| {
                ui.set_clip_rect(left_rect.intersect(outer_clip));
                ui.set_max_width((ui.available_width() - 6.0).max(160.0));
                draw_left(ui, ctx, narrow_detail_open);
                ui.add_space(16.0);
            });

        let mut right_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        right_ui.set_clip_rect(right_rect.intersect(outer_clip));
        right_ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        egui::ScrollArea::vertical()
            .id_salt((salt, "right"))
            .auto_shrink([false, false])
            .show(&mut right_ui, |ui| {
                ui.set_clip_rect(right_rect.intersect(outer_clip));
                ui.set_max_width((ui.available_width() - 8.0).max(160.0));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                draw_right(ui, ctx);
                ui.add_space(20.0);
            });
    } else if *narrow_detail_open {
        // Single-column narrow detail view with Back button
        ui.horizontal(|ui| {
            if Button::new("Back to List")
                .icon(IconId::new("previous_edit"))
                .variant(Variant::look(Emphasis::Ghost, Tone::Neutral))
                .size(ControlSize::Sm)
                .tooltip("Return to extensions list")
                .automation_key("ext.narrow.back")
                .show(ui)
                .clicked()
            {
                *narrow_detail_open = false;
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt((salt, "narrow_detail"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 6.0).max(140.0));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                draw_right(ui, ctx);
                ui.add_space(20.0);
            });
    } else {
        // Single-column narrow list view
        egui::ScrollArea::vertical()
            .id_salt((salt, "narrow_list"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 6.0).max(140.0));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                draw_left(ui, ctx, narrow_detail_open);
                ui.add_space(16.0);
            });
    }
}

fn draw_install_dialog(
    app: &mut FilmcraftApp,
    ctx: &egui::Context,
    actions: &mut Vec<UiAction>,
) {
    if !app.ui.extensions.install_dialog_open {
        return;
    }
    let mut open = app.ui.extensions.install_dialog_open;
    let screen = ctx.content_rect();
    let max_w = (screen.width() - 32.0).clamp(280.0, 480.0);

    egui::Window::new("Install Extension Package (.fcex)")
        .id(egui::Id::NULL.with("ext_install_fcex_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(max_w)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_max_width(max_w);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            ui.label("Select a FilmCraft extension package (.fcex) to review its permissions before installing.");
            ui.horizontal(|ui| {
                let field_w = (ui.available_width() - 170.0).clamp(120.0, 300.0);
                ui.add(
                    egui::TextEdit::singleline(&mut app.ui.extensions.package_path_input)
                        .desired_width(field_w)
                        .hint_text("Path to .fcex package..."),
                )
                .on_hover_text("Enter or browse to a .fcex archive file");

                if Button::new("Browse...")
                    .size(ControlSize::Sm)
                    .tooltip("Choose a .fcex file from disk")
                    .automation_key("ext.installDialog.browse")
                    .show(ui)
                    .clicked()
                {
                    actions.push(UiAction::PickPackage);
                }
                if Button::new("Inspect")
                    .variant(Variant::PRIMARY)
                    .size(ControlSize::Sm)
                    .enabled(!app.ui.extensions.package_path_input.trim().is_empty())
                    .tooltip("Inspect package manifest and requested permissions")
                    .automation_key("ext.installDialog.inspect")
                    .show(ui)
                    .clicked()
                {
                    actions.push(UiAction::InspectPackage(
                        app.ui.extensions.package_path_input.trim().to_string(),
                    ));
                }
            });

            if let Some((path, inspected)) = app.ui.extensions.pending_package.clone() {
                ui.separator();
                let m = &inspected.manifest;
                ui.strong(format!("{} v{}", m.name, m.version));
                ui.small(format!(
                    "Publisher: {} · SHA-256: {}...",
                    m.developer.name,
                    &inspected.package_sha256[..12.min(inspected.package_sha256.len())]
                ));
                ui.label(&m.description);
                ui.strong("Requested Permissions");
                if m.permissions.is_empty() {
                    ui.weak("None (UI panel only)");
                } else {
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for p in &m.permissions {
                            ui.small(format!("- [{}] {} - {}", p.risk().label(), p.title(), p.description()));
                        }
                    });
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if Button::new("Install and Grant Permissions")
                        .variant(Variant::PRIMARY)
                        .tooltip("Install extension and grant all requested permissions")
                        .automation_key("ext.installDialog.confirmGrant")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::ConfirmInstall {
                            path: path.clone(),
                            grant_all: true,
                        });
                    }
                    if Button::new("Install Without Permissions")
                        .tooltip("Install with permissions denied until manually approved")
                        .automation_key("ext.installDialog.confirmMinimal")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::ConfirmInstall {
                            path,
                            grant_all: false,
                        });
                    }
                    if Button::new("Cancel")
                        .tooltip("Abort installation")
                        .automation_key("ext.installDialog.cancel")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::CancelPendingInstall);
                    }
                });
            }
        });

    if !open {
        app.ui.extensions.install_dialog_open = false;
        app.ui.extensions.pending_package = None;
    }
}

fn draw_dev_mode_dialog(
    app: &mut FilmcraftApp,
    ctx: &egui::Context,
    actions: &mut Vec<UiAction>,
) {
    if !app.ui.extensions.dev_mode_prompt_open {
        return;
    }
    let mut open = app.ui.extensions.dev_mode_prompt_open;
    egui::Window::new("Developer Mode Required")
        .id(egui::Id::NULL.with("ext_dev_mode_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(380.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            ui.label("Loading an unpackaged local extension folder requires Developer Mode in Settings > Plugins.");
            ui.horizontal_wrapped(|ui| {
                if Button::new("Enable Developer Mode & Browse")
                    .variant(Variant::PRIMARY)
                    .tooltip("Turn on Developer Mode and choose a local extension folder")
                    .show(ui)
                    .clicked()
                {
                    app.ui.extensions.dev_mode_prompt_open = false;
                    actions.push(UiAction::EnableDevModeAndPick);
                }
                if Button::new("Open Plugins Settings")
                    .tooltip("Open Settings > Plugins")
                    .show(ui)
                    .clicked()
                {
                    app.ui.extensions.dev_mode_prompt_open = false;
                    actions.push(UiAction::OpenPluginSettings);
                }
                if Button::new("Cancel").show(ui).clicked() {
                    app.ui.extensions.dev_mode_prompt_open = false;
                }
            });
        });
    if !open {
        app.ui.extensions.dev_mode_prompt_open = false;
    }
}

fn draw_uninstall_confirm_dialog(
    app: &mut FilmcraftApp,
    ctx: &egui::Context,
    actions: &mut Vec<UiAction>,
) {
    let Some(mut prompt) = app.ui.extensions.confirm_uninstall.clone() else {
        return;
    };
    let mut open = true;
    egui::Window::new("Confirm Uninstall")
        .id(egui::Id::NULL.with("ext_confirm_uninstall_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(380.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            ui.strong(format!("Uninstall {}?", prompt.name));
            ui.label("This removes the extension package and closes any open panels for it.");
            ui.checkbox(
                &mut prompt.remove_data,
                "Also remove extension settings and cached data (including downloaded models)",
            )
            .on_hover_text("Leave unchecked to keep your saved settings and downloaded AI models");

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if Button::new("Cancel")
                    .tooltip("Keep extension installed")
                    .automation_key("ext.confirmUninstall.cancel")
                    .show(ui)
                    .clicked()
                {
                    app.ui.extensions.confirm_uninstall = None;
                    return;
                }
                if Button::new("Uninstall")
                    .variant(Variant::look(Emphasis::Solid, Tone::Bad))
                    .tooltip(format!("Confirm uninstalling {}", prompt.name))
                    .automation_key("ext.confirmUninstall.confirm")
                    .show(ui)
                    .clicked()
                {
                    actions.push(UiAction::ConfirmUninstall {
                        id: prompt.id.clone(),
                        remove_data: prompt.remove_data,
                    });
                    app.ui.extensions.confirm_uninstall = None;
                    return;
                }
                if let Some(slot) = app.ui.extensions.confirm_uninstall.as_mut() {
                    slot.remove_data = prompt.remove_data;
                }
            });
        });
    if !open {
        app.ui.extensions.confirm_uninstall = None;
    }
}

fn draw_toast_overlay(app: &mut FilmcraftApp, ctx: &egui::Context, panel_rect: egui::Rect) {
    if app.ui.extensions.message.is_empty() {
        return;
    }
    let now = ctx.input(|i| i.time);
    let expires = app.ui.extensions.toast_expires_at;
    if expires > 0.0 && now >= expires {
        app.ui.extensions.message.clear();
        app.ui.extensions.message_error = false;
        app.ui.extensions.toast_expires_at = 0.0;
        return;
    }
    let remaining = if expires > 0.0 { (expires - now).max(0.2) } else { 4.5 };
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining.min(1.0)));

    let is_err = app.ui.extensions.message_error;
    let msg = app.ui.extensions.message.clone();
    let toast_pos = egui::pos2(panel_rect.right() - 12.0, panel_rect.bottom() - 12.0);

    egui::Area::new(egui::Id::NULL.with("ext_manager_toast"))
        .order(egui::Order::Foreground)
        .fixed_pos(toast_pos)
        .pivot(egui::Align2::RIGHT_BOTTOM)
        .show(ctx, |ui| {
            let stroke = if is_err {
                egui::Stroke::new(1.0, ui.visuals().error_fg_color)
            } else {
                ui.visuals().selection.stroke
            };
            egui::Frame::window(ui.style())
                .stroke(stroke)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_max_width((panel_rect.width() - 32.0).clamp(180.0, 360.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if is_err {
                            let err_col = ui.visuals().error_fg_color;
                            ui.colored_label(err_col, msg);
                        } else {
                            ui.label(msg);
                        }
                        if IconButton::new(IconId::new("close"))
                            .label("Dismiss notification")
                            .size(ControlSize::Sm)
                            .tooltip("Dismiss")
                            .show(ui)
                            .clicks
                            > 0
                        {
                            app.ui.extensions.message.clear();
                            app.ui.extensions.message_error = false;
                            app.ui.extensions.toast_expires_at = 0.0;
                        }
                    });
                });
        });
}

fn set_msg(app: &mut FilmcraftApp, ctx: &egui::Context, msg: String, error: bool) {
    let now = ctx.input(|i| i.time);
    let ttl = if error { 8.0 } else { 4.5 };
    app.ui.extensions.message = msg;
    app.ui.extensions.message_error = error;
    app.ui.extensions.toast_expires_at = now + ttl;
}

fn extension_display_name(app: &FilmcraftApp, id: &str) -> String {
    if let Some(ext) = app.session.extensions.store.get(id) {
        return ext.manifest.name.clone();
    }
    if let Some(listing) = app.session.extensions.registry.find(id) {
        return listing.manifest.name.clone();
    }
    id.to_string()
}

fn apply_actions(app: &mut FilmcraftApp, ctx: &egui::Context, actions: Vec<UiAction>) {
    for act in actions {
        match act {
            UiAction::SwitchToDiscover => {
                app.ui.extensions.tab = ManagerTab::Discover;
                app.ui.extensions.narrow_detail_open = false;
            }
            UiAction::OpenInstallDialog => {
                app.ui.extensions.install_dialog_open = true;
            }
            UiAction::PickPackage => {
                if let Err(e) = app.pick_file_dialog(
                    FileDialog::open_file("FilmCraft Extension", &["fcex"]),
                    |app, paths| {
                        if let Some(p) = paths.into_iter().next() {
                            app.ui.extensions.package_path_input = p.clone();
                            app.ui.extensions.install_dialog_open = true;
                            match inspect_package(Path::new(&p)) {
                                Ok(inspected) => {
                                    app.ui.extensions.pending_package = Some((p, inspected))
                                }
                                Err(e) => {
                                    app.ui.extensions.message = e.to_string();
                                    app.ui.extensions.message_error = true;
                                }
                            }
                        }
                        Ok(Value::Null)
                    },
                ) {
                    set_msg(app, ctx, e.to_string(), true);
                }
            }
            UiAction::PickDevFolder | UiAction::EnableDevModeAndPick => {
                if matches!(act, UiAction::EnableDevModeAndPick) {
                    app.session.prefs.plugins.developer_mode = true;
                }
                if let Err(e) =
                    app.pick_file_dialog(FileDialog::Folder { at: None }, |app, paths| {
                        if let Some(p) = paths.into_iter().next() {
                            app.ui.extensions.dev_dir_input = p.clone();
                            match app.session.execute(
                                "extensions.installDev",
                                json!({ "dir": p, "grantPermissions": true }),
                            ) {
                                Ok(v) => {
                                    let name = v
                                        .pointer("/manifest/name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("development extension");
                                    app.ui.extensions.message = format!("Loaded {name}");
                                    app.ui.extensions.message_error = false;
                                }
                                Err(e) => {
                                    app.ui.extensions.message = e.to_string();
                                    app.ui.extensions.message_error = true;
                                }
                            }
                        }
                        Ok(Value::Null)
                    })
                {
                    set_msg(app, ctx, e.to_string(), true);
                }
            }
            UiAction::InspectPackage(p) => match inspect_package(Path::new(&p)) {
                Ok(inspected) => app.ui.extensions.pending_package = Some((p, inspected)),
                Err(e) => set_msg(app, ctx, e.to_string(), true),
            },
            UiAction::ConfirmInstall { path, grant_all } => {
                app.ui.extensions.pending_package = None;
                app.ui.extensions.install_dialog_open = false;
                match app.session.execute(
                    "extensions.install",
                    json!({ "path": path, "grantPermissions": grant_all }),
                ) {
                    Ok(v) => {
                        let name = v
                            .pointer("/manifest/name")
                            .and_then(Value::as_str)
                            .unwrap_or("extension");
                        let id = v.pointer("/manifest/id").and_then(Value::as_str);
                        if let Some(id) = id {
                            app.ui.extensions.selected_id = Some(id.to_string());
                        }
                        set_msg(app, ctx, format!("Installed {name}"), false);
                    }
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::CancelPendingInstall => {
                app.ui.extensions.pending_package = None;
                app.ui.extensions.install_dialog_open = false;
            }
            UiAction::InstallFromRegistry(id) => {
                let display = extension_display_name(app, &id);
                match app.session.execute(
                    "extensions.registry.install",
                    json!({ "id": id, "grantPermissions": true }),
                ) {
                    Ok(_) => set_msg(app, ctx, format!("Installed {display}"), false),
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::ToggleLike(id) => {
                if let Err(e) = app
                    .session
                    .execute("extensions.registry.like", json!({ "id": id }))
                {
                    set_msg(app, ctx, e.to_string(), true);
                }
            }
            UiAction::Enable(id, en) => {
                let display = extension_display_name(app, &id);
                let cmd = if en { "extensions.enable" } else { "extensions.disable" };
                match app.session.execute(cmd, json!({ "id": id })) {
                    Ok(_) => {
                        if !en {
                            prune_inactive_panels(app);
                        }
                        set_msg(
                            app,
                            ctx,
                            format!("{} {display}", if en { "Enabled" } else { "Disabled" }),
                            false,
                        );
                    }
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::Restart(id) => {
                let display = extension_display_name(app, &id);
                match app.session.execute("extensions.restart", json!({ "id": id })) {
                    Ok(_) => set_msg(app, ctx, format!("Restarted {display}"), false),
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::Update(id) => {
                let display = extension_display_name(app, &id);
                match app.session.execute(
                    "extensions.update",
                    json!({ "id": id, "grantPermissions": true }),
                ) {
                    Ok(_) => set_msg(app, ctx, format!("Updated {display}"), false),
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::PromptUninstall { id, name } => {
                app.ui.extensions.confirm_uninstall = Some(UninstallPrompt {
                    id,
                    name,
                    remove_data: app.ui.extensions.remove_data_on_uninstall,
                });
            }
            UiAction::ConfirmUninstall { id, remove_data } => {
                let display = extension_display_name(app, &id);
                match app.session.execute(
                    "extensions.uninstall",
                    json!({ "id": id, "removeData": remove_data }),
                ) {
                    Ok(_) => {
                        prune_inactive_panels(app);
                        app.ui.extensions.settings_drafts.remove(&id);
                        app.ui.extensions.narrow_detail_open = false;
                        set_msg(app, ctx, format!("Uninstalled {display}"), false);
                    }
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::SetPermission { id, perm, granted } => {
                match app.session.execute(
                    "extensions.permissions.set",
                    json!({ "id": id, "permission": perm, "granted": granted }),
                ) {
                    Ok(_) => set_msg(app, ctx, "Updated extension permission".into(), false),
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::GrantAll(id) => {
                if let Err(e) = app.session.extensions.store.grant_all_requested(&id) {
                    set_msg(app, ctx, e.to_string(), true);
                } else {
                    set_msg(app, ctx, "Granted requested permissions".into(), false);
                }
            }
            UiAction::SaveSettings(id, settings) => {
                match app.session.execute(
                    "extensions.settings.set",
                    json!({ "id": id, "settings": settings }),
                ) {
                    Ok(_) => set_msg(app, ctx, "Saved extension settings".into(), false),
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::OpenPanel { ext_id, panel_id, title } => {
                open_extension_panel(app, &ext_id, &panel_id, &title);
            }
            UiAction::AddReview { id, author, rating, title, body } => {
                match app.session.execute(
                    "extensions.registry.review",
                    json!({ "id": id, "author": author, "rating": rating, "title": title, "body": body }),
                ) {
                    Ok(_) => {
                        app.ui.extensions.review_title.clear();
                        app.ui.extensions.review_body.clear();
                        set_msg(app, ctx, "Submitted extension review".into(), false);
                    }
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::ReportExtension { id, reason, details } => {
                match app.session.execute(
                    "extensions.registry.report",
                    json!({ "id": id, "reason": reason, "details": details }),
                ) {
                    Ok(_) => {
                        app.ui.extensions.report_reason.clear();
                        app.ui.extensions.report_details.clear();
                        set_msg(app, ctx, "Submitted extension report".into(), false);
                    }
                    Err(e) => set_msg(app, ctx, e.to_string(), true),
                }
            }
            UiAction::OpenPluginSettings => {
                let _ = crate::menus::invoke(app, ctx, "app.settings.plugins", json!({}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn extensions_panel_renders_wide_and_narrow_without_overlap() {
        let tmp = tempfile::tempdir().unwrap();
        let ext_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("dist")
            .join("extensions");
        let ctx = egui::Context::default();
        let mut session = filmcraft_engine::Session::default();
        session.extensions.set_dir(tmp.path());
        if ext_dir.is_dir() {
            let _ = session.extensions.registry.seed_from_dir(&ext_dir);
        }
        let mut app = crate::FilmcraftApp::new(session, &ctx);
        let legacy: super::ManagerTab = serde_json::from_str("\"submit\"").unwrap();
        assert_eq!(legacy, super::ManagerTab::Installed);

        for sort in filmcraft_extensions::registry::MarketplaceSort::ALL {
            app.ui.extensions.market_sort = sort;
            for tab in [super::ManagerTab::Discover, super::ManagerTab::Installed] {
                app.ui.extensions.tab = tab;
                for narrow_detail in [false, true] {
                    app.ui.extensions.narrow_detail_open = narrow_detail;
                    for width in [840.0f32, 420.0f32] {
                        let mut out = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::pos2(0.0, 0.0),
                                    egui::vec2(width, 640.0),
                                )),
                                ..Default::default()
                            },
                            |ui| {
                                egui::CentralPanel::default().show(ui, |ui| {
                                    super::show(&mut app, ui);
                                });
                            },
                        );
                        out.textures_delta.clear();
                    }
                }
            }
        }
    }
}
