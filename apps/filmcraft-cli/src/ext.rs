//! Developer and operator tooling for FilmCraft extensions (`filmcraft-cli ext ...`).

use std::path::{Path, PathBuf};

use filmcraft_extension_api::{EXTENSION_API_VERSION, check_compatibility};
use filmcraft_extensions::{
    ExtensionStore, LocalRegistry,
    package::{inspect_package, load_manifest_from_dir, pack_extension},
    portal::{DraftMetadata, PortalStore},
};
use serde_json::{Value, json};

use crate::{Args, fail, print, usage};

const EXT_HELP: &str = "\
filmcraft-cli ext: build, validate, package, inspect, and publish FilmCraft extensions

SUBCOMMANDS
  ext init <dir> [--id <id>] [--name <Name>] [--sdk-path <path>]
                                  scaffold a new Rust extension project
  ext validate <dir | file.fcex>  validate manifest, API version compatibility, and checksums
  ext pack <dir> --out <out.fcex> bundle binaries/assets and checksums into a .fcex package
  ext inspect <file.fcex>         inspect manifest, permissions, and file manifest of a .fcex
  ext publish-local <file.fcex> [--changelog <text>] [--verified] [--data-dir <dir>]
                                  publish a .fcex package into the local marketplace registry
  ext list [--query <q>] [--installed] [--data-dir <dir>]
                                  list local marketplace listings or installed extensions
";

pub fn run(a: &Args) {
    let sub = a.pos(1).unwrap_or("help");
    match sub {
        "help" | "-h" => out!("{EXT_HELP}"),
        "init" => {
            let dir = a.pos(2).unwrap_or_else(|| usage("ext init <dir> [--id <id>] [--name <Name>]"));
            let id = a.opt("--id").unwrap_or("com.example.my-extension");
            let name = a.opt("--name").unwrap_or("My FilmCraft Extension");
            let sdk_path = a.opt("--sdk-path");
            match init_extension(Path::new(dir), id, name, sdk_path) {
                Ok(v) => print(a, &v),
                Err(e) => fail(format!("ext init: {e}")),
            }
        }
        "validate" => {
            let target = a.pos(2).unwrap_or_else(|| usage("ext validate <dir | file.fcex>"));
            match validate_target(Path::new(target)) {
                Ok(v) => print(a, &v),
                Err(e) => fail(format!("ext validate: {e}")),
            }
        }
        "pack" => {
            let dir = a.pos(2).unwrap_or_else(|| usage("ext pack <dir> --out <out.fcex>"));
            let out_path = a.opt("--out").or_else(|| a.pos(3)).unwrap_or_else(|| usage("ext pack <dir> --out <out.fcex>"));
            match pack_target(Path::new(dir), Path::new(out_path)) {
                Ok(v) => print(a, &v),
                Err(e) => fail(format!("ext pack: {e}")),
            }
        }
        "inspect" => {
            let pkg = a.pos(2).unwrap_or_else(|| usage("ext inspect <file.fcex>"));
            match inspect_target(Path::new(pkg)) {
                Ok(v) => print(a, &v),
                Err(e) => fail(format!("ext inspect: {e}")),
            }
        }
        "publish-local" => {
            let pkg = a.pos(2).unwrap_or_else(|| usage("ext publish-local <file.fcex> [--changelog <text>] [--verified]"));
            let data_dir = resolve_data_dir(a);
            let changelog = a.opt("--changelog").unwrap_or("Published via filmcraft-cli ext publish-local");
            let verified = a.flag("--verified");
            match publish_local(Path::new(pkg), &data_dir, changelog, verified) {
                Ok(v) => print(a, &v),
                Err(e) => fail(format!("ext publish-local: {e}")),
            }
        }
        "list" => {
            let data_dir = resolve_data_dir(a);
            let query = a.opt("--query").unwrap_or("");
            let installed_only = a.flag("--installed");
            let v = list_extensions(&data_dir, query, installed_only);
            print(a, &v);
        }
        other => usage(format!("unknown ext subcommand `{other}` (run `filmcraft-cli ext help`)")),
    }
}

fn resolve_data_dir(a: &Args) -> PathBuf {
    a.opt("--data-dir")
        .map(PathBuf::from)
        .or_else(filmcraft_engine::autosave::default_data_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("filmcraft-data"))
}

pub fn init_extension(dir: &Path, id: &str, name: &str, sdk_path: Option<&str>) -> Result<Value, String> {
    let manifest_path = dir.join("manifest.json");
    if manifest_path.exists() {
        return Err(format!("{} already exists", manifest_path.display()));
    }
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let crate_slug = id
        .rsplit('.')
        .next()
        .unwrap_or("filmcraft-extension")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>();

    let exe_rel = format!("bin/{crate_slug}{}", std::env::consts::EXE_SUFFIX);
    let target_key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let mut entrypoints = serde_json::Map::new();
    entrypoints.insert(target_key, json!(exe_rel));
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "name": name,
        "version": "0.1.0",
        "description": format!("{name} extension for FilmCraft."),
        "developer": {
            "name": "Third-Party Developer",
            "verified": false
        },
        "apiVersion": {
            "min": EXTENSION_API_VERSION
        },
        "categories": ["utility"],
        "permissions": [
            { "kind": "uiPanel" },
            { "kind": "timelineRead" },
            { "kind": "notifications" }
        ],
        "entrypoints": entrypoints,
        "panels": [
            {
                "id": "main",
                "title": name
            }
        ],
        "settings": [
            {
                "key": "greeting",
                "label": "Greeting",
                "kind": "text",
                "default": "Hello from FilmCraft Extension!"
            }
        ],
        "license": "MIT"
    });

    let manifest_bytes = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    let parsed: filmcraft_extension_api::ExtensionManifest =
        serde_json::from_str(&manifest_bytes).map_err(|e| e.to_string())?;
    parsed.validate().map_err(|e| e.to_string())?;

    let sdk_dep = match sdk_path {
        Some(p) => format!("filmcraft-ext-sdk = {{ path = {p:?} }}"),
        None => "# Point this to your local FilmCraft checkout's sdk/filmcraft-ext-sdk:\nfilmcraft-ext-sdk = { path = \"../filmcraft/sdk/filmcraft-ext-sdk\" }".to_string(),
    };
    let cargo_toml = format!(
        "[package]\nname = \"{crate_slug}\"\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\n\n[dependencies]\n{sdk_dep}\nserde_json = \"1\"\n\n[workspace]\n"
    );
    let main_rs = r#"use filmcraft_ext_sdk::api::{StatusTone, UiEvent, UiTree};
use filmcraft_ext_sdk::{
    Extension, HostContext, SdkResult, banner, divider, heading, primary_button, serve_stdio, text,
};
use serde_json::Value;

struct MyExtension {
    greeting: String,
    last_status: String,
}

impl Default for MyExtension {
    fn default() -> Self {
        Self {
            greeting: "Hello from FilmCraft Extension!".into(),
            last_status: String::new(),
        }
    }
}

impl Extension for MyExtension {
    fn init(&mut self, _ctx: &HostContext, settings: Value) -> SdkResult<()> {
        if let Some(g) = settings.get("greeting").and_then(Value::as_str) {
            self.greeting = g.to_string();
        }
        Ok(())
    }

    fn on_settings_changed(&mut self, settings: Value) {
        if let Some(g) = settings.get("greeting").and_then(Value::as_str) {
            self.greeting = g.to_string();
        }
    }

    fn render_panel(&mut self, _panel_id: &str, ctx: &HostContext) -> SdkResult<UiTree> {
        let mut nodes = vec![
            heading("Extension Panel"),
            banner(StatusTone::Good, format!("Sandbox `{}` · {}", ctx.extension_id, self.greeting)),
            divider(),
            primary_button("ping_btn", "Check Active Sequence", true),
        ];
        if !self.last_status.is_empty() {
            nodes.push(text(&self.last_status));
        }
        Ok(UiTree::new(nodes))
    }

    fn on_panel_event(&mut self, panel_id: &str, event: UiEvent, ctx: &HostContext) -> SdkResult<Option<UiTree>> {
        if let UiEvent::ButtonClicked { id } = event
            && id == "ping_btn"
        {
            let info = ctx.timeline_info()?;
            self.last_status = match info.active_sequence {
                Some(seq) => format!("Sequence `{}` ({:.2}s)", seq.name, seq.duration_seconds),
                None => "No sequence is currently open.".into(),
            };
            let _ = ctx.toast("info", "Extension Check", &self.last_status);
            return Ok(Some(self.render_panel(panel_id, ctx)?));
        }
        Ok(None)
    }
}

fn main() {
    if let Err(e) = serve_stdio(MyExtension::default()) {
        eprintln!("extension exited with error: {e}");
        std::process::exit(1);
    }
}
"#;

    std::fs::write(&manifest_path, manifest_bytes).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("Cargo.toml"), cargo_toml).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src").join("main.rs"), main_rs).map_err(|e| e.to_string())?;
    Ok(json!({
        "created": dir.display().to_string(),
        "id": id,
        "name": name,
        "crate": crate_slug,
    }))
}

pub fn validate_target(target: &Path) -> Result<Value, String> {
    if target.is_file() || target.extension().and_then(|e| e.to_str()) == Some("fcex") {
        return inspect_target(target);
    }
    let manifest = load_manifest_from_dir(target).map_err(|e| e.to_string())?;
    check_compatibility(
        EXTENSION_API_VERSION,
        &manifest.api_version.min,
        manifest.api_version.max.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let exe_rel = manifest.resolve_entrypoint(std::env::consts::OS, std::env::consts::ARCH);
    let exe_exists = exe_rel.is_some_and(|rel| target.join(rel).is_file());
    Ok(json!({
        "valid": true,
        "kind": "directory",
        "id": manifest.id,
        "version": manifest.version,
        "apiCompatible": true,
        "hostApiVersion": EXTENSION_API_VERSION,
        "entrypoint": exe_rel,
        "entrypointExists": exe_exists,
        "permissions": manifest.permissions,
    }))
}

pub fn pack_target(dir: &Path, out_path: &Path) -> Result<Value, String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let packed = pack_extension(dir, out_path).map_err(|e| e.to_string())?;
    Ok(json!({
        "package": out_path.display().to_string(),
        "id": packed.id,
        "version": packed.version,
        "fileCount": packed.file_count,
        "bytes": packed.total_bytes,
        "sha256": packed.package_sha256,
    }))
}

pub fn inspect_target(pkg: &Path) -> Result<Value, String> {
    let inspected = inspect_package(pkg).map_err(|e| e.to_string())?;
    let compat = check_compatibility(
        EXTENSION_API_VERSION,
        &inspected.manifest.api_version.min,
        inspected.manifest.api_version.max.as_deref(),
    );
    Ok(json!({
        "valid": true,
        "kind": "package",
        "sha256": inspected.package_sha256,
        "checksumsVerified": inspected.checksums_verified,
        "fileCount": inspected.file_count,
        "bytes": inspected.total_bytes,
        "apiCompatible": compat.is_ok(),
        "compatibilityError": compat.err().map(|e| e.to_string()),
        "manifest": inspected.manifest,
    }))
}

pub fn publish_local(pkg: &Path, data_dir: &Path, changelog: &str, verified: bool) -> Result<Value, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(pkg).map_err(|e| e.to_string())?;
    let mut reg = LocalRegistry::default();
    reg.set_dir(data_dir);
    let mut portal = PortalStore::default();
    portal.set_dir(data_dir);

    let admin_pass = "local-cli-admin-pass";
    let _ = portal
        .ensure_bootstrap_admin("local-reviewer", "reviewer@filmcraft.local", admin_pass)
        .map_err(|e| e.to_string())?;
    let admin_sess = portal.login("local-reviewer", admin_pass).map_err(|e| e.to_string())?;

    let draft = portal
        .create_or_update_draft(
            &admin_sess.token,
            &bytes,
            DraftMetadata { changelog: changelog.to_string(), ..DraftMetadata::default() },
            &reg,
        )
        .map_err(|e| e.to_string())?;
    portal
        .submit_for_review(&admin_sess.token, &draft.id, &reg)
        .map_err(|e| e.to_string())?;
    portal
        .approve_submission(&admin_sess.token, &draft.id, verified, &reg)
        .map_err(|e| e.to_string())?;
    let sub = portal
        .publish_submission(&admin_sess.token, &draft.id, &mut reg)
        .map_err(|e| e.to_string())?;

    Ok(json!({
        "published": true,
        "id": sub.extension_id,
        "version": sub.version,
        "sha256": sub.sha256,
        "submissionId": draft.id,
        "packagePath": sub.package_path.display().to_string(),
        "registryDir": reg.registry_dir().map(|p| p.display().to_string()),
    }))
}

pub fn list_extensions(data_dir: &Path, query: &str, installed_only: bool) -> Value {
    let mut store = ExtensionStore::default();
    store.set_dir(data_dir);
    let installed: Vec<Value> = store
        .list()
        .iter()
        .map(|ext| {
            json!({
                "id": ext.manifest.id,
                "name": ext.manifest.name,
                "version": ext.manifest.version,
                "enabled": ext.enabled,
                "source": ext.source,
            })
        })
        .collect();
    if installed_only {
        return json!({ "installed": installed });
    }
    let mut reg = LocalRegistry::default();
    reg.set_dir(data_dir);
    let listings: Vec<Value> = reg
        .search(query, None)
        .into_iter()
        .map(|l| {
            json!({
                "id": l.manifest.id,
                "name": l.manifest.name,
                "version": l.manifest.version,
                "developer": l.manifest.developer.name,
                "categories": l.manifest.categories,
                "ratingAvg": l.rating_avg,
                "ratingCount": l.rating_count,
                "downloads": l.downloads,
                "verifiedPublisher": l.verified_publisher,
            })
        })
        .collect();
    json!({
        "marketplace": listings,
        "installed": installed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_validate_pack_inspect_and_publish_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("my-ext");
        let fcex_path = tmp.path().join("dist/my-ext.fcex");
        let data_dir = tmp.path().join("data");

        let init = init_extension(&src_dir, "org.test.sample", "Sample Ext", None).unwrap();
        assert_eq!(init["id"], "org.test.sample");
        std::fs::create_dir_all(src_dir.join("bin")).unwrap();
        let exe_name = format!("sample{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(src_dir.join("bin").join(&exe_name), b"#!/bin/sh\n").unwrap();

        let val_dir = validate_target(&src_dir).unwrap();
        assert_eq!(val_dir["valid"], true);
        assert_eq!(val_dir["entrypointExists"], true);

        let packed = pack_target(&src_dir, &fcex_path).unwrap();
        assert_eq!(packed["id"], "org.test.sample");
        assert!(fcex_path.is_file());

        let inspected = inspect_target(&fcex_path).unwrap();
        assert_eq!(inspected["valid"], true);
        assert_eq!(inspected["apiCompatible"], true);

        let published = publish_local(&fcex_path, &data_dir, "Initial release", true).unwrap();
        assert_eq!(published["published"], true);
        assert_eq!(published["id"], "org.test.sample");

        let catalog = list_extensions(&data_dir, "sample", false);
        assert_eq!(catalog["marketplace"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn shipped_manifests_are_valid_and_compatible() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        for rel in [
            "sdk/templates/basic-rust-extension/manifest.json",
            "examples/hello-timeline-ext/manifest.json",
            "extensions/filmcraft-caption-generator/manifest.json",
        ] {
            let text = std::fs::read_to_string(root.join(rel)).unwrap();
            let manifest = filmcraft_extension_api::ExtensionManifest::from_json_str(&text)
                .unwrap_or_else(|e| panic!("{rel}: {e}"));
            manifest.validate().unwrap_or_else(|e| panic!("{rel}: {e}"));
        }
    }
}
