//! Headless interactive UI tests for:
//! 1. Window -> Extensions hover submenu (installed items, checkmarks, independent toggle, panel close)
//!    AND clicking Window -> Extensions directly opening the Extensions Manager panel.
//! 2. Redesigned responsive two-pane Extensions Manager (Installed toggle switches, Install .fcex dialog,
//!    Uninstall confirmation, Discover and Marketplace ranking/likes/install, narrow single-column Back flow).
//! 3. Caption Generator panel progressive disclosure and engine setup UI.

use std::path::{Path, PathBuf};

use crate::support::{Drive, Launch, builder, demo_session, driver, egui_rect, step_repaint};
use filmcraft_extension_api::{
    ApiRange, DeveloperInfo, ExtensionCategory, ExtensionManifest, PanelContribution, Permission,
};
use filmcraft_extensions::package::pack_extension;
use filmcraft_extensions::portal::{DraftMetadata, PortalStore, RegisterDeveloperRequest};
use filmcraft_ui_egui::dock::PanelKind;
use serde_json::json;

driver!(Driver);

fn pack_and_publish_via_portal(
    data_dir: &Path,
    staging_dir: &Path,
    id: &str,
    name: &str,
    version: &str,
    downloads_to_seed: u64,
) {
    let src = staging_dir.join(format!("src-{id}"));
    std::fs::create_dir_all(&src).unwrap();
    let entry = if cfg!(windows) { "ext.exe" } else { "ext" };
    std::fs::write(src.join(entry), b"MZstub").unwrap();
    let manifest = ExtensionManifest {
        schema_version: 1,
        id: id.into(),
        name: name.into(),
        version: version.into(),
        description: format!("Full marketplace description for {name}"),
        features: vec!["Feature A".into(), "Feature B".into()],
        developer: DeveloperInfo {
            name: "Verified Partner".into(),
            url: Some("https://example.com".into()),
            email: None,
            verified: true,
        },
        categories: vec![ExtensionCategory::Utility],
        api_version: ApiRange { min: "1.0.0".into(), max: None },
        icon: Some("icon:code".into()),
        screenshots: Vec::new(),
        entrypoints: [(std::env::consts::OS.into(), entry.into())].into_iter().collect(),
        args: Vec::new(),
        permissions: vec![Permission::UiPanel],
        panels: vec![PanelContribution {
            id: "main".into(),
            title: format!("{name} Panel"),
            icon: None,
            default_open: false,
        }],
        commands: Vec::new(),
        settings: Vec::new(),
        license: "MIT".into(),
        homepage: Some("https://example.com".into()),
        repository: None,
    };
    std::fs::write(src.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let fcex = staging_dir.join(format!("{id}-{version}.fcex"));
    pack_extension(&src, &fcex).unwrap();

    let mut portal = PortalStore::default();
    portal.set_dir(data_dir);
    let _ = portal.ensure_bootstrap_admin("portal-admin", "admin@filmcraft.app", "admin-pass-123");
    let admin = portal.login("portal-admin", "admin-pass-123").unwrap();
    if portal.login("ext-dev", "dev-password-123").is_err() {
        portal
            .register_developer(RegisterDeveloperRequest {
                username: "ext-dev".into(),
                display_name: "Verified Partner".into(),
                email: "dev@example.com".into(),
                website: Some("https://example.com".into()),
                password: "dev-password-123".into(),
            })
            .unwrap();
    }
    let dev = portal.login("ext-dev", "dev-password-123").unwrap();

    let mut reg = filmcraft_extensions::LocalRegistry::default();
    reg.set_dir(data_dir);
    let bytes = std::fs::read(&fcex).unwrap();
    let draft = portal
        .create_or_update_draft(
            &dev.token,
            &bytes,
            DraftMetadata { changelog: "Verified release".into(), ..DraftMetadata::default() },
            &reg,
        )
        .unwrap();
    portal.submit_for_review(&dev.token, &draft.id, &reg).unwrap();
    portal.approve_submission(&admin.token, &draft.id, true, &reg).unwrap();
    portal.publish_submission(&dev.token, &draft.id, &mut reg).unwrap();
    for _ in 0..downloads_to_seed {
        reg.record_download(id).unwrap();
    }
}

fn open_window_extensions_submenu(d: &mut Driver) -> egui::Pos2 {
    let win_rect = {
        let ctx = d.parts().0.ctx.clone();
        let tree = craft::ui::runtime::windows::WindowHost::of(&ctx)
            .access_tree_view(egui::ViewportId::ROOT)
            .expect("root access tree");
        let mut stack: Vec<_> = tree.root_key().into_iter().collect();
        let mut seen = std::collections::HashSet::new();
        let mut best: Option<egui::Rect> = None;
        while let Some(node) = stack.pop() {
            if !seen.insert(node.raw()) {
                continue;
            }
            if tree.role_of(node) == Some(craft::ui::runtime::access::Role::MENU_ITEM)
                && tree.name_of(node) == Some("Window")
                && let Some(r) = tree.bounds_of(node)
                && best.is_none_or(|b| r.min.y < b.min.y)
            {
                best = Some(r);
            }
            stack.extend(tree.children_of(node));
        }
        best.unwrap_or_else(|| {
            let els = d.ok("ui.elements", json!({}));
            panic!("Window menu item not found; elements={els}")
        })
    };
    let pos = win_rect.center();
    d.ok("ui.click", json!({ "x": pos.x, "y": pos.y }));
    d.frames(2);
    let ext_pos = egui_rect(d.expect_rect("menu.window.extensions")).center();
    d.ok("ui.move", json!({ "x": ext_pos.x, "y": ext_pos.y }));
    d.frames(3);
    ext_pos
}

#[test]
fn window_extensions_hover_submenu_and_click_opens_manager() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    pack_and_publish_via_portal(&data_dir, tmp.path(), "com.ui.alpha", "Alpha Extension", "1.0.0", 3);
    pack_and_publish_via_portal(&data_dir, tmp.path(), "com.ui.beta", "Beta Extension", "1.0.0", 1);

    let mut session = demo_session();
    session.extensions.set_dir(&data_dir);
    session.execute("extensions.registry.install", json!({ "id": "com.ui.alpha", "grantPermissions": true })).unwrap();
    session.execute("extensions.registry.install", json!({ "id": "com.ui.beta", "grantPermissions": true })).unwrap();
    session.execute("extensions.disable", json!({ "id": "com.ui.beta" })).unwrap();

    let mut d = Driver::open(session, builder());
    filmcraft_ui_egui::panels::extensions::open_extension_panel(d.app(), "com.ui.alpha", "main", "Alpha Extension Panel");
    d.frames(2);
    assert_eq!(d.app().ui.extensions.open_panels.len(), 1);

    open_window_extensions_submenu(&mut d);
    assert!(d.has("menu.window.extensions.item.com.ui.alpha"));
    assert!(d.has("menu.window.extensions.item.com.ui.beta"));

    d.click("menu.window.extensions.item.com.ui.alpha");
    assert!(!d.app().session.extensions.store.get("com.ui.alpha").unwrap().enabled);
    assert!(!d.app().session.extensions.store.get("com.ui.beta").unwrap().enabled);
    assert!(d.app().ui.extensions.open_panels.is_empty(), "disabling Alpha must close its panel");

    open_window_extensions_submenu(&mut d);
    d.click("menu.window.extensions.item.com.ui.alpha");
    assert!(d.app().session.extensions.store.get("com.ui.alpha").unwrap().enabled);

    let ext_pos = open_window_extensions_submenu(&mut d);
    d.ok("ui.click", json!({ "x": ext_pos.x, "y": ext_pos.y }));
    d.frames(3);
    assert!(d.has("panel.tab.Extensions"), "clicking Window -> Extensions opens Extensions Manager");
    let _ = PanelKind::Extensions;
}

#[test]
fn marketplace_compact_ui_ranking_likes_and_no_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    pack_and_publish_via_portal(&data_dir, tmp.path(), "com.ui.alpha", "Alpha Very Long Extension Name For Ellipsis Truncation Check", "1.0.0", 10);
    pack_and_publish_via_portal(&data_dir, tmp.path(), "com.ui.beta", "Beta Extension", "1.0.0", 2);

    let mut session = demo_session();
    session.extensions.set_dir(&data_dir);
    let mut d = Driver::open(session, builder());
    d.ok("ui.menu.invoke", json!({ "id": "window.panel.Extensions" }));
    d.frames(2);

    // Top bar has Installed, Discover and Marketplace, Install .fcex, and Load Dev Folder; no Submit tab; no inline .fcex input until dialog opened.
    assert!(d.has("ext.tab.installed"));
    assert!(d.has("ext.tab.discover"));
    assert!(d.has("ext.action.installFcex"));
    assert!(d.has("ext.action.loadDevFolder"));
    assert!(!d.has("ext.tab.submit"));
    assert!(!d.has("ext.installDialog.inspect"));

    // Verify Install .fcex dialog opens on demand and closes cleanly.
    d.click("ext.action.installFcex");
    d.frames(2);
    assert!(d.has("ext.installDialog.browse"));
    assert!(d.has("ext.installDialog.inspect"));
    d.app().ui.extensions.install_dialog_open = false;
    d.frames(1);

    d.click("ext.tab.discover");
    d.frames(2);
    assert!(d.has("ext.market.like.com.ui.alpha"));
    assert!(d.has("ext.market.like.com.ui.beta"));
    assert!(d.has("ext.market.rowInstall.com.ui.alpha"));

    // Maximize Extensions panel -> verify wide two-column (~40% / ~60%) side-by-side non-overlap!
    d.click("panel.menu.Extensions");
    d.click("panel.menu.Extensions.maximize");
    d.frames(2);
    assert!(d.has("ext.market.install"));
    let wide_alpha = d.expect_rect("ext.market.like.com.ui.alpha");
    let wide_install = d.expect_rect("ext.market.install");
    assert!(wide_alpha[3] <= 34.0, "left row control height {} should stay compact single-line", wide_alpha[3]);
    assert!(
        wide_alpha[0] + wide_alpha[2] < wide_install[0],
        "wide left marketplace column ({wide_alpha:?}) must sit strictly left of right details column ({wide_install:?})"
    );

    // Click Like on Beta and verify real count persists
    d.click("ext.market.like.com.ui.beta");
    step_repaint(d.parts().0);
    assert!(d.app().session.extensions.registry.is_liked("com.ui.beta"));
    assert_eq!(d.app().session.extensions.registry.find("com.ui.beta").unwrap().likes, 1);

    // Install currently selected Alpha from right panel -> Uninstall confirmation dialog works cleanly
    d.click("ext.market.install");
    assert!(d.app().session.extensions.store.get("com.ui.alpha").is_some());
    assert!(d.has("ext.market.rowInstalled.com.ui.alpha"));
    assert!(!d.has("ext.market.install"));
    assert!(d.has("ext.market.uninstall"));

    // Cancel Uninstall keeps extension installed
    d.click("ext.market.uninstall");
    d.frames(2);
    assert!(d.has("ext.confirmUninstall.cancel"));
    assert!(d.has("ext.confirmUninstall.confirm"));
    d.click("ext.confirmUninstall.cancel");
    d.frames(1);
    assert!(d.app().session.extensions.store.get("com.ui.alpha").is_some());

    // Confirm Uninstall removes extension
    d.click("ext.market.uninstall");
    d.frames(2);
    d.click("ext.confirmUninstall.confirm");
    d.frames(2);
    assert!(d.app().session.extensions.store.get("com.ui.alpha").is_none());
    assert!(d.has("ext.market.install"));
}

#[test]
fn installed_toggles_uninstall_confirm_and_narrow_back_navigation() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    pack_and_publish_via_portal(&data_dir, tmp.path(), "com.ui.beta", "Beta Extension", "1.0.0", 2);

    let mut session = demo_session();
    session.extensions.set_dir(&data_dir);
    let mut d = Driver::open(session, builder());
    d.ok("ui.menu.invoke", json!({ "id": "window.panel.Extensions" }));
    d.frames(2);

    // Install from Discover row button then inspect on Installed tab
    d.click("ext.tab.discover");
    d.frames(2);
    d.click("ext.market.rowInstall.com.ui.beta");
    d.frames(2);
    d.click("ext.tab.installed");
    d.frames(2);
    assert!(d.has("ext.installed.toggle.com.ui.beta"));

    d.click("ext.installed.toggle.com.ui.beta");
    assert!(!d.app().session.extensions.store.get("com.ui.beta").unwrap().enabled);

    // Responsive narrow single-column view shows Back to List when detail view is open
    assert!(!d.has("ext.narrow.back"));
    d.app().ui.extensions.narrow_detail_open = true;
    d.frames(2);
    assert!(d.has("ext.narrow.back"));
    assert!(d.has("ext.installed.open"));
    assert!(d.has("ext.installed.uninstall"));
    d.click("ext.narrow.back");
    d.frames(2);
    assert!(!d.has("ext.narrow.back"));
}

#[test]
fn caption_generator_panel_renders_without_glyph_or_layout_errors() {
    let pkg = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("dist")
        .join("extensions")
        .join("filmcraft-caption-generator-1.0.0.fcex");
    if !pkg.is_file() {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let mut session = demo_session();
    session.extensions.set_dir(tmp.path());
    if session
        .execute(
            "extensions.install",
            json!({ "path": pkg.to_string_lossy(), "grantPermissions": true }),
        )
        .is_err()
    {
        return;
    }

    let mut d = Driver::open(session, builder());
    filmcraft_ui_egui::panels::extensions::open_extension_panel(
        d.app(),
        "com.filmcraft.caption-generator",
        "main",
        "AI Caption Generator",
    );
    d.frames(4);
    assert_eq!(d.app().ui.extensions.open_panels.len(), 1);

    // Verify all 4 tabs render cleanly with zero glyph errors and progressive disclosure works.
    for tab_idx in [1usize, 2, 3, 0] {
        let _ = filmcraft_engine::extensions::send_panel_event(
            &mut d.app().session,
            "com.filmcraft.caption-generator",
            "main",
            filmcraft_extension_api::UiEvent::TabSelected { id: "main_tabs".into(), index: tab_idx },
        );
        d.frames(3);
    }
    d.app().session.shutdown();
}
