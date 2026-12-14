//! Discover and Marketplace view inside the native Extensions Manager panel.

use std::path::Path;

use craft::behavior::IconId;
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{ControlSize, Variant};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::display::{Badge, BadgeShape, Icon};
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use filmcraft_extension_api::{EXTENSION_API_VERSION, ExtensionCategory, check_compatibility};
use filmcraft_extensions::RegistryListing;
use filmcraft_extensions::registry::{MarketplaceSort, format_compact_count};

use super::{
    MARKETPLACE_PAGE_SIZE, UiAction, draw_listing_icon, registry_asset_texture, split_master_detail,
};
use crate::FilmcraftApp;

pub(super) fn draw(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    actions: &mut Vec<UiAction>,
) {
    let mut cats = vec![Entry::new(String::new(), "All Categories".to_string())];
    for c in ExtensionCategory::ALL {
        let key = serde_json::to_string(&c)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        cats.push(Entry::new(key, c.label().to_string()));
    }
    let sort_entries: Vec<_> = MarketplaceSort::ALL
        .iter()
        .map(|s| Entry::new(sort_enum_to_key(*s).to_string(), s.label().to_string()))
        .collect();

    let prev_search = app.ui.extensions.search.clone();
    let prev_cat = app.ui.extensions.category.clone();
    let mut sort_key = sort_enum_to_key(app.ui.extensions.market_sort).to_string();
    let prev_sort_key = sort_key.clone();

    // Full-width top search + filters bar
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        let search_w = (ui.available_width() - 320.0).clamp(150.0, 340.0);
        ui.add(
            egui::TextEdit::singleline(&mut app.ui.extensions.search)
                .desired_width(search_w)
                .hint_text("Search extensions"),
        )
        .on_hover_text("Search marketplace extensions by name, developer, or description");

        Select::new("Category", Bind::bound(&mut app.ui.extensions.category), &cats)
            .tooltip("Filter marketplace extensions by category")
            .automation_key("ext.category")
            .show(ui);

        Select::new("Sort", Bind::bound(&mut sort_key), &sort_entries)
            .tooltip("Sort marketplace extensions")
            .automation_key("ext.sort")
            .show(ui);
    });

    if sort_key != prev_sort_key {
        app.ui.extensions.market_sort = sort_key_to_enum(&sort_key);
    }
    if app.ui.extensions.search != prev_search
        || app.ui.extensions.category != prev_cat
        || sort_key != prev_sort_key
    {
        app.ui.extensions.market_page = 0;
    }
    ui.add_space(8.0);

    let cat_filter: Option<ExtensionCategory> = if app.ui.extensions.category.is_empty() {
        None
    } else {
        serde_json::from_str(&format!("\"{}\"", app.ui.extensions.category)).ok()
    };
    let offset = app
        .ui
        .extensions
        .market_page
        .saturating_mul(MARKETPLACE_PAGE_SIZE);
    let page = app.session.extensions.registry.query(
        &app.ui.extensions.search,
        cat_filter,
        app.ui.extensions.market_sort,
        offset,
        MARKETPLACE_PAGE_SIZE,
    );

    if page.listings.is_empty() {
        ui.add_space(24.0);
        egui::Frame::group(ui.style())
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.strong("No matching extensions found");
                    ui.add_space(4.0);
                    ui.weak("Try another search term or switch back to All Categories.");
                    ui.add_space(8.0);
                    if Button::new("Clear Filters")
                        .size(ControlSize::Sm)
                        .tooltip("Reset marketplace search and category filters")
                        .show(ui)
                        .clicked()
                    {
                        app.ui.extensions.search.clear();
                        app.ui.extensions.category.clear();
                        app.ui.extensions.market_page = 0;
                    }
                });
            });
        return;
    }

    if app
        .ui
        .extensions
        .selected_id
        .as_deref()
        .is_none_or(|id| !page.listings.iter().any(|l| l.manifest.id == id))
    {
        app.ui.extensions.selected_id = page.listings.first().map(|l| l.manifest.id.clone());
    }
    let selected_listing = app
        .ui
        .extensions
        .selected_id
        .as_deref()
        .and_then(|id| page.listings.iter().find(|l| l.manifest.id == id))
        .cloned();
    let liked_rows: Vec<bool> = page
        .listings
        .iter()
        .map(|l| app.session.extensions.registry.is_liked(&l.manifest.id))
        .collect();
    let installed_flags: Vec<bool> = page
        .listings
        .iter()
        .map(|l| app.session.extensions.store.get(&l.manifest.id).is_some())
        .collect();
    let registry_dir = app
        .session
        .extensions
        .registry
        .registry_dir()
        .map(Path::to_path_buf);
    let total_pages = page.total.div_ceil(MARKETPLACE_PAGE_SIZE).max(1);

    let mut narrow_detail_open = app.ui.extensions.narrow_detail_open;
    let mut state = (app, actions);
    split_master_detail(
        ui,
        "ext_market",
        &mut narrow_detail_open,
        &mut state,
        |ui, (app, actions), narrow_open| {
            ui.small(if page.total == 1 {
                "1 extension".to_string()
            } else {
                format!("{} extensions", page.total)
            });
            ui.add_space(4.0);
            for (idx, item) in page.listings.iter().enumerate() {
                let is_sel =
                    app.ui.extensions.selected_id.as_deref() == Some(item.manifest.id.as_str());
                draw_compact_market_row(
                    ui,
                    item,
                    MarketRowCtx {
                        registry_dir: registry_dir.as_deref(),
                        selected_id: &mut app.ui.extensions.selected_id,
                        narrow_detail_open: narrow_open,
                        liked: liked_rows[idx],
                        installed: installed_flags[idx],
                        selected: is_sel,
                    },
                    actions,
                );
                ui.add_space(4.0);
            }
            if total_pages > 1 {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let cur_page = app.ui.extensions.market_page + 1;
                    if Button::new("Previous")
                        .size(ControlSize::Sm)
                        .enabled(app.ui.extensions.market_page > 0)
                        .tooltip("Previous page")
                        .show(ui)
                        .clicked()
                    {
                        app.ui.extensions.market_page =
                            app.ui.extensions.market_page.saturating_sub(1);
                    }
                    ui.small(format!("Page {cur_page} of {total_pages}"));
                    if Button::new("Next")
                        .size(ControlSize::Sm)
                        .enabled(page.has_more)
                        .tooltip("Next page")
                        .show(ui)
                        .clicked()
                    {
                        app.ui.extensions.market_page =
                            app.ui.extensions.market_page.saturating_add(1);
                    }
                });
            }
        },
        |ui, (app, actions)| {
            if let Some(listing) = selected_listing {
                draw_marketplace_details(app, ui, &listing, actions);
            }
        },
    );
    state.0.ui.extensions.narrow_detail_open = narrow_detail_open;

    // Subtle footer info tooltip without cluttering the list pane
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        IconButton::new(IconId::new("info"))
            .label("Marketplace Info")
            .tooltip("Extensions are verified and published through the external FilmCraft Developer Portal before appearing here.")
            .size(ControlSize::Sm)
            .show(ui);
        ui.small("Discover and Marketplace · Verified catalog");
    });
}

struct MarketRowCtx<'a> {
    registry_dir: Option<&'a Path>,
    selected_id: &'a mut Option<String>,
    narrow_detail_open: &'a mut bool,
    liked: bool,
    installed: bool,
    selected: bool,
}

fn draw_compact_market_row(
    ui: &mut egui::Ui,
    item: &RegistryListing,
    row_ctx: MarketRowCtx<'_>,
    actions: &mut Vec<UiAction>,
) {
    let id = &item.manifest.id;
    let compat_ok = check_compatibility(
        EXTENSION_API_VERSION,
        &item.manifest.api_version.min,
        item.manifest.api_version.max.as_deref(),
    )
    .is_ok();
    let fill = if row_ctx.selected {
        ui.visuals().selection.bg_fill
    } else {
        ui.visuals().faint_bg_color
    };
    let stroke = if row_ctx.selected {
        ui.visuals().selection.stroke
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };

    let frame_resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(160.0));
            ui.horizontal(|ui| {
                ui.set_height(24.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                draw_listing_icon(ui, row_ctx.registry_dir, item, 18.0);
                let mut select_clicked = false;

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    if row_ctx.installed {
                        let out = Button::new("Installed")
                            .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                            .size(ControlSize::Sm)
                            .tooltip(format!("{} is already installed — click to view details", item.manifest.name))
                            .automation_key(format!("ext.market.rowInstalled.{id}"))
                            .show(ui);
                        // Paint crisp vector tick indicator at left edge of Installed chip
                        let r = out.response.rect;
                        let p1 = egui::pos2(r.min.x + 5.0, r.center().y);
                        let p2 = egui::pos2(r.min.x + 7.5, r.center().y + 2.5);
                        let p3 = egui::pos2(r.min.x + 11.5, r.center().y - 2.5);
                        ui.painter().line_segment(
                            [p1, p2],
                            egui::Stroke::new(1.4, ui.visuals().selection.stroke.color),
                        );
                        ui.painter().line_segment(
                            [p2, p3],
                            egui::Stroke::new(1.4, ui.visuals().selection.stroke.color),
                        );
                        if out.clicked() {
                            select_clicked = true;
                        }
                    } else if Button::new("Install")
                        .variant(Variant::PRIMARY)
                        .size(ControlSize::Sm)
                        .enabled(compat_ok)
                        .tooltip(if compat_ok {
                            format!("Install {}", item.manifest.name)
                        } else {
                            "Incompatible with your FilmCraft API version".to_string()
                        })
                        .automation_key(format!("ext.market.rowInstall.{id}"))
                        .show(ui)
                        .clicked()
                    {
                        *row_ctx.selected_id = Some(id.clone());
                        actions.push(UiAction::InstallFromRegistry(id.clone()));
                    }

                    let like_clicked = Button::new(format_compact_count(item.likes))
                        .icon(IconId::new("star_filled"))
                        .variant(if row_ctx.liked {
                            Variant::look(Emphasis::Soft, Tone::Accent)
                        } else {
                            Variant::look(Emphasis::Ghost, Tone::Neutral)
                        })
                        .size(ControlSize::Sm)
                        .tooltip(if row_ctx.liked {
                            format!("Remove like ({} Likes)", item.likes)
                        } else {
                            format!("Like extension ({} Likes)", item.likes)
                        })
                        .automation_key(format!("ext.market.like.{id}"))
                        .show(ui)
                        .clicked();
                    if like_clicked {
                        actions.push(UiAction::ToggleLike(id.clone()));
                    }

                    ui.small(format!("{} Downloads", format_compact_count(item.downloads)))
                        .on_hover_text(format!("{} total Downloads", item.downloads));

                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let text = if row_ctx.selected {
                            egui::RichText::new(&item.manifest.name)
                                .strong()
                                .color(ui.visuals().strong_text_color())
                        } else {
                            egui::RichText::new(&item.manifest.name)
                        };
                        let name_resp = ui
                            .add(egui::Label::new(text).truncate().sense(egui::Sense::click()))
                            .on_hover_text(format!("Select {}", item.manifest.name));
                        if name_resp.clicked() {
                            select_clicked = true;
                        }
                    });
                });

                if select_clicked {
                    *row_ctx.selected_id = Some(id.clone());
                    *row_ctx.narrow_detail_open = true;
                }
            });
        });

    let click_resp = frame_resp
        .response
        .interact(egui::Sense::click())
        .on_hover_text(format!("View details for {}", item.manifest.name));
    if click_resp.clicked() {
        *row_ctx.selected_id = Some(id.clone());
        *row_ctx.narrow_detail_open = true;
    }
}

fn draw_marketplace_details(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    listing: &RegistryListing,
    actions: &mut Vec<UiAction>,
) {
    let m = &listing.manifest;
    let reg_dir = app
        .session
        .extensions
        .registry
        .registry_dir()
        .map(Path::to_path_buf);
    let verified = listing.verified_publisher || m.developer.verified;
    let liked = app.session.extensions.registry.is_liked(&m.id);
    let compat_res = check_compatibility(
        EXTENSION_API_VERSION,
        &m.api_version.min,
        m.api_version.max.as_deref(),
    );

    // Header: Icon, Name, Version & Verified Badges, Publisher
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
        draw_listing_icon(ui, reg_dir.as_deref(), listing, 40.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_wrapped(|ui| {
                ui.heading(egui::RichText::new(&m.name).strong());
                Badge::new(format!("v{}", m.version))
                    .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                    .shape(BadgeShape::Tag)
                    .show(ui);
                if verified {
                    Badge::new("Verified")
                        .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                        .shape(BadgeShape::Tag)
                        .tooltip("Verified FilmCraft extension publisher")
                        .show(ui);
                }
            });
            let rating_text = if listing.rating_count > 0 {
                format!("{:.1}/5 ({})", listing.rating_avg, listing.rating_count)
            } else {
                "No ratings yet".to_string()
            };
            ui.small(format!(
                "{} · {} Downloads · {} Likes · {}",
                m.developer.name,
                format_compact_count(listing.downloads),
                format_compact_count(listing.likes),
                rating_text
            ));
        });
    });

    ui.add_space(8.0);
    draw_marketplace_action_bar(app, ui, listing, compat_res.is_ok(), liked, actions);
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(8.0);

    // Description
    ui.strong("Description");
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

    // Screenshots gallery area
    draw_marketplace_screenshots(ui, reg_dir.as_deref(), listing);

    // Version & Changelog
    ui.add_space(12.0);
    ui.strong("Version and Changelog");
    ui.add_space(4.0);
    let short_sha = &listing.package_sha256[..12.min(listing.package_sha256.len())];
    ui.small(format!(
        "Version {} · API {}+ · Size {:.1} KB · SHA-256 {short_sha}...",
        m.version,
        m.api_version.min,
        listing.package_bytes as f64 / 1024.0
    ))
    .on_hover_text(format!("Package SHA-256: {}", listing.package_sha256));
    if !listing.published_at.is_empty() {
        ui.small(format!("Updated: {}", listing.published_at));
    }
    if !listing.changelog.is_empty() {
        ui.add_space(4.0);
        ui.label(&listing.changelog);
    }

    // Developer
    ui.add_space(12.0);
    ui.strong("Developer");
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(format!(
            "{}{}",
            m.developer.name,
            if verified { " (Verified Publisher)" } else { "" }
        ));
        if let Some(hp) = m.homepage.as_deref().or(m.developer.url.as_deref()) {
            ui.hyperlink_to("Website", hp).on_hover_text(hp);
        }
        if let Some(repo) = m.repository.as_deref() {
            ui.hyperlink_to("Source Code", repo).on_hover_text(repo);
        }
        if let Some(email) = m.developer.email.as_deref() {
            ui.small(email);
        }
    });

    // Required Permissions
    ui.add_space(12.0);
    ui.strong("Required Permissions");
    ui.add_space(4.0);
    if m.permissions.is_empty() {
        ui.weak("No special permissions required.");
    } else {
        for p in &m.permissions {
            ui.label(format!("- [{}] {}", p.risk().label(), p.title()))
                .on_hover_text(p.description());
        }
    }

    // Reviews
    draw_marketplace_reviews(app, ui, listing, actions);
}

fn draw_marketplace_action_bar(
    app: &FilmcraftApp,
    ui: &mut egui::Ui,
    listing: &RegistryListing,
    compat_ok: bool,
    liked: bool,
    actions: &mut Vec<UiAction>,
) {
    let m = &listing.manifest;
    let installed_ext = app.session.extensions.store.get(&m.id);
    let update_ver = installed_ext
        .and_then(|e| {
            app.session
                .extensions
                .registry
                .check_update(&e.manifest.id, &e.manifest.version)
        })
        .map(|u| u.manifest.version.clone());

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        if installed_ext.is_none() {
            let label = if compat_ok { "Install" } else { "Incompatible" };
            if Button::new(label)
                .variant(Variant::PRIMARY)
                .enabled(compat_ok)
                .tooltip(if compat_ok {
                    format!("Install {} from Discover and Marketplace", m.name)
                } else {
                    "Extension requires a different FilmCraft Extension API version".to_string()
                })
                .automation_key("ext.market.install")
                .show(ui)
                .clicked()
            {
                actions.push(UiAction::InstallFromRegistry(m.id.clone()));
            }
        } else if let Some(upd) = update_ver {
            if Button::new(format!("Update Available (v{upd})"))
                .variant(Variant::PRIMARY)
                .tooltip(format!("Update {} to v{upd}", m.name))
                .automation_key("ext.market.update")
                .show(ui)
                .clicked()
            {
                actions.push(UiAction::Update(m.id.clone()));
            }
            if Button::new("Uninstall")
                .variant(Variant::look(Emphasis::Ghost, Tone::Bad))
                .tooltip(format!("Uninstall {}", m.name))
                .automation_key("ext.market.uninstall")
                .show(ui)
                .clicked()
            {
                actions.push(UiAction::PromptUninstall {
                    id: m.id.clone(),
                    name: m.name.clone(),
                });
            }
        } else {
            if let Some(ext) = installed_ext
                && let Some(p) = m.panels.first()
                && Button::new(format!("Open {}", p.title))
                    .variant(Variant::PRIMARY)
                    .enabled(ext.enabled)
                    .tooltip(if ext.enabled {
                        format!("Open {}", p.title)
                    } else {
                        "Extension is disabled; enable it from Installed to open".to_string()
                    })
                    .automation_key("ext.market.open")
                    .show(ui)
                    .clicked()
            {
                actions.push(UiAction::OpenPanel {
                    ext_id: m.id.clone(),
                    panel_id: p.id.clone(),
                    title: p.title.clone(),
                });
            }
            if Button::new("Uninstall")
                .variant(Variant::look(Emphasis::Ghost, Tone::Bad))
                .tooltip(format!("Uninstall {}", m.name))
                .automation_key("ext.market.uninstall")
                .show(ui)
                .clicked()
            {
                actions.push(UiAction::PromptUninstall {
                    id: m.id.clone(),
                    name: m.name.clone(),
                });
            }
        }

        let like_label = if liked {
            format!("Liked ({})", listing.likes)
        } else {
            format!("Like ({})", listing.likes)
        };
        if Button::new(like_label)
            .icon(IconId::new("star_filled"))
            .variant(if liked {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::look(Emphasis::Ghost, Tone::Neutral)
            })
            .tooltip(if liked {
                "Remove your like for this extension"
            } else {
                "Like this extension"
            })
            .automation_key("ext.market.detailLike")
            .show(ui)
            .clicked()
        {
            actions.push(UiAction::ToggleLike(m.id.clone()));
        }
    });
}

fn draw_marketplace_screenshots(
    ui: &mut egui::Ui,
    reg_dir: Option<&Path>,
    listing: &RegistryListing,
) {
    ui.add_space(12.0);
    ui.strong("Screenshots and Previews");
    ui.add_space(4.0);
    if listing.manifest.screenshots.is_empty() {
        egui::Frame::group(ui.style())
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    Icon::new(IconSpec::svg(IconId::new("grid")))
                        .tone(Tone::Neutral)
                        .show(ui);
                    ui.weak("No screenshots provided for this extension yet.");
                });
            });
        return;
    }

    for sc in &listing.manifest.screenshots {
        if let Some(tex) = registry_asset_texture(ui.ctx(), reg_dir, listing, &sc.path) {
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

fn draw_marketplace_reviews(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    listing: &RegistryListing,
    actions: &mut Vec<UiAction>,
) {
    let m = &listing.manifest;
    ui.add_space(12.0);
    let rev_header = if listing.rating_count > 0 {
        format!("Reviews ({})", listing.rating_count)
    } else {
        "Reviews (No ratings yet)".to_string()
    };
    egui::CollapsingHeader::new(rev_header)
        .default_open(listing.rating_count > 0)
        .show(ui, |ui| {
            let reviews: Vec<_> = app
                .session
                .extensions
                .registry
                .reviews_for(&m.id)
                .into_iter()
                .cloned()
                .collect();
            for rev in &reviews {
                egui::Frame::group(ui.style())
                    .corner_radius(6.0)
                    .show(ui, |ui| {
                        ui.strong(format!("{}/5 · {}", rev.rating, rev.title));
                        ui.small(format!("by {} · {}", rev.author, rev.created_at));
                        ui.label(&rev.body);
                    });
                ui.add_space(4.0);
            }

            ui.add_space(8.0);
            ui.strong("Submit Review");
            let ext_ui = &mut app.ui.extensions;
            if !(1..=5).contains(&ext_ui.review_rating) {
                ext_ui.review_rating = 5;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Rating:");
                for star in 1..=5u8 {
                    if ui
                        .selectable_label(ext_ui.review_rating == star, format!("{star}/5"))
                        .on_hover_text(format!("Rate {star} out of 5 stars"))
                        .clicked()
                    {
                        ext_ui.review_rating = star;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Author:");
                ui.add(
                    egui::TextEdit::singleline(&mut ext_ui.review_author)
                        .hint_text("Your name"),
                )
                .on_hover_text("Optional author name displayed with your review");
            });
            ui.horizontal(|ui| {
                ui.label("Title:  ");
                ui.add(
                    egui::TextEdit::singleline(&mut ext_ui.review_title)
                        .hint_text("Short summary"),
                )
                .on_hover_text("Review headline");
            });
            ui.add(
                egui::TextEdit::multiline(&mut ext_ui.review_body)
                    .desired_rows(2)
                    .hint_text("Share your experience with this extension..."),
            )
            .on_hover_text("Write optional review details");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if Button::new("Post Review")
                    .variant(Variant::PRIMARY)
                    .size(ControlSize::Sm)
                    .tooltip("Publish your review to the local marketplace catalog")
                    .show(ui)
                    .clicked()
                {
                    actions.push(UiAction::AddReview {
                        id: m.id.clone(),
                        author: ext_ui.review_author.clone(),
                        rating: ext_ui.review_rating,
                        title: ext_ui.review_title.clone(),
                        body: ext_ui.review_body.clone(),
                    });
                }
                if Button::new("Report Extension...")
                    .size(ControlSize::Sm)
                    .tooltip("Flag a security, broken package, or policy issue")
                    .show(ui)
                    .clicked()
                {
                    ext_ui.report_open = !ext_ui.report_open;
                }
            });

            if ext_ui.report_open {
                ui.add_space(8.0);
                ui.separator();
                ui.strong("Report Extension");
                ui.horizontal(|ui| {
                    ui.label("Reason:");
                    ui.add(
                        egui::TextEdit::singleline(&mut ext_ui.report_reason)
                            .hint_text("Reason for reporting"),
                    );
                });
                ui.add(
                    egui::TextEdit::multiline(&mut ext_ui.report_details)
                        .desired_rows(2)
                        .hint_text("Additional details..."),
                );
                if Button::new("Submit Report")
                    .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                    .size(ControlSize::Sm)
                    .enabled(!ext_ui.report_reason.trim().is_empty())
                    .tooltip("Submit issue report")
                    .show(ui)
                    .clicked()
                {
                    actions.push(UiAction::ReportExtension {
                        id: m.id.clone(),
                        reason: ext_ui.report_reason.clone(),
                        details: ext_ui.report_details.clone(),
                    });
                    ext_ui.report_open = false;
                }
            }
        });
}

fn sort_key_to_enum(key: &str) -> MarketplaceSort {
    match key {
        "most-downloaded" => MarketplaceSort::MostDownloaded,
        "most-liked" => MarketplaceSort::MostLiked,
        "recently-updated" => MarketplaceSort::RecentlyUpdated,
        "new-releases" => MarketplaceSort::NewReleases,
        _ => MarketplaceSort::MostPopular,
    }
}

fn sort_enum_to_key(sort: MarketplaceSort) -> &'static str {
    match sort {
        MarketplaceSort::MostPopular => "most-popular",
        MarketplaceSort::MostDownloaded => "most-downloaded",
        MarketplaceSort::MostLiked => "most-liked",
        MarketplaceSort::RecentlyUpdated => "recently-updated",
        MarketplaceSort::NewReleases => "new-releases",
    }
}
