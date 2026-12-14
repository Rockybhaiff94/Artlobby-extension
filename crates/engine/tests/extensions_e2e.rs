//! End-to-end integration tests for FilmCraft's Extension Platform & Caption Generator.

use std::path::{Path, PathBuf};
use std::process::Command;

use filmcraft_engine::{Session, extensions::insert_captions_into_session};
use filmcraft_extension_api::{
    CaptionCueInput, EXTENSION_API_VERSION, ExtensionManifest, InsertCaptionsParams, Permission,
    UiEvent, check_compatibility,
};
use filmcraft_extensions::{
    ExtensionStore, InstallSource, RuntimeStatus,
    package::{inspect_package, pack_extension},
    portal::{DraftMetadata, PortalStore, RegisterDeveloperRequest, SubmissionStatus},
};
use filmcraft_media::Generator;
use filmcraft_media::generators::GeneratorSource;
use filmcraft_project::{Label, TrackKind};
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("resolve workspace root")
}

/// Compiles a small standalone extension binary into `dir/bin/<name><EXE_SUFFIX>` via `rustc`
/// so crash/permission/lifecycle tests work hermetically without requiring workspace mocks.
fn compile_mock_extension(dir: &Path, id: &str, bin_stem: &str, version: &str) {
    let bin_name = format!("{bin_stem}{}", std::env::consts::EXE_SUFFIX);
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let src_path = dir.join("mock_ext.rs");
    let out_bin = bin_dir.join(&bin_name);

    let code = r#"
use std::io::{self, BufRead, Write};

fn main() {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut stdout = io::stdout();
    let mut counter = 0u64;
    while let Some(Ok(line)) = lines.next() {
        if line.trim().is_empty() { continue; }
        if line.contains("\"method\":\"ext.initialize\"") {
            let id = extract_id(&line);
            let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"apiVersion\":\"1.0.0\",\"ready\":true}}}}");
            let _ = stdout.flush();
        } else if line.contains("\"method\":\"ext.panel.render\"") {
            let id = extract_id(&line);
            counter += 1;
            let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"root\":[{{\"kind\":\"heading\",\"text\":\"Mock #{counter}\"}}],\"status\":null}}}}");
            let _ = stdout.flush();
        } else if line.contains("\"method\":\"ext.panel.event\"") {
            let id = extract_id(&line);
            if line.contains("\"id\":\"crash\"") {
                std::process::exit(42);
            }
            if line.contains("\"id\":\"query_timeline\"") {
                let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":999,\"method\":\"host.timeline.getInfo\",\"params\":null}}");
                let _ = stdout.flush();
                let resp = match lines.next() {
                    Some(Ok(r)) => r,
                    _ => break,
                };
                let ok_flag = !resp.contains("\"error\"");
                let denied = resp.contains("-32010");
                let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"root\":[{{\"kind\":\"heading\",\"text\":\"TimelineOk={ok_flag}:Denied={denied}\"}}],\"status\":null}}}}");
                let _ = stdout.flush();
            } else {
                let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":null}}");
                let _ = stdout.flush();
            }
        } else if line.contains("\"method\":\"ext.command.invoke\"") {
            let id = extract_id(&line);
            let _ = writeln!(stdout, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"counter\":{counter}}}}}");
            let _ = stdout.flush();
        }
    }
}

fn extract_id(json: &str) -> u64 {
    if let Some(pos) = json.find("\"id\":") {
        let rest = &json[pos + 5..];
        let digits: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse().unwrap_or(1);
    }
    1
}
"#;
    std::fs::write(&src_path, code).unwrap();

    let mut rustc_cmd = Command::new("rustc");
    rustc_cmd.arg("--edition=2024");
    if let Ok(linker) = std::env::var("CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER") {
        rustc_cmd.arg("--target").arg("x86_64-pc-windows-gnullvm").arg("-C").arg(format!("linker={linker}"));
    } else if let Ok(linker) = std::env::var("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER") {
        rustc_cmd.arg("-C").arg(format!("linker={linker}"));
    }
    let status = rustc_cmd
        .arg(&src_path)
        .arg("-o")
        .arg(&out_bin)
        .status()
        .expect("invoke rustc for mock extension");
    assert!(status.success(), "rustc failed compiling mock extension");
    let _ = std::fs::remove_file(&src_path);

    let target_key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let mut entrypoints = serde_json::Map::new();
    entrypoints.insert(target_key, json!(format!("bin/{bin_name}")));

    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "name": format!("Mock Ext {version}"),
        "version": version,
        "description": "Integration test mock extension",
        "developer": { "name": "FilmCraft QA", "verified": true },
        "categories": ["utility"],
        "apiVersion": { "min": EXTENSION_API_VERSION },
        "entrypoints": entrypoints,
        "permissions": [
            { "kind": "uiPanel" },
            { "kind": "timelineRead" }
        ],
        "panels": [{ "id": "main", "title": "Mock Panel" }],
        "commands": [{ "id": "ping", "title": "Ping" }]
    });
    std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
}

#[test]
fn third_party_fcex_lifecycle_permissions_update_and_crash_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let v1_dir = tmp.path().join("ext_v1");
    let v2_dir = tmp.path().join("ext_v2");
    let v1_pkg = tmp.path().join("mock-1.0.0.fcex");
    let v2_pkg = tmp.path().join("mock-1.1.0.fcex");

    compile_mock_extension(&v1_dir, "org.qa.mock", "mock-ext", "1.0.0");
    compile_mock_extension(&v2_dir, "org.qa.mock", "mock-ext", "1.1.0");
    pack_extension(&v1_dir, &v1_pkg).unwrap();
    pack_extension(&v2_dir, &v2_pkg).unwrap();

    let inspected = inspect_package(&v1_pkg).unwrap();
    assert!(inspected.checksums_verified);
    assert_eq!(inspected.manifest.id, "org.qa.mock");

    let mut session = Session::default();
    session.extensions.set_dir(&data_dir);
    session.execute("file.newSequence", json!({ "name": "E2ESeq", "fps": 24.0 })).unwrap();

    // Direct desktop registry publishing must be removed/rejected!
    assert!(
        session
            .execute("extensions.registry.submit", json!({ "path": v1_pkg.to_string_lossy() }))
            .is_err()
    );

    // Publish through authenticated Developer Portal workflow with mandatory review + approval
    let mut portal = PortalStore::default();
    portal.set_dir(&data_dir);
    let _ = portal
        .ensure_bootstrap_admin("portal-admin", "admin@filmcraft.app", "admin-pass-123")
        .unwrap();
    let admin_sess = portal.login("portal-admin", "admin-pass-123").unwrap();
    portal
        .register_developer(RegisterDeveloperRequest {
            username: "qa-author".into(),
            display_name: "QA Author".into(),
            email: "qa@example.com".into(),
            website: Some("https://example.com".into()),
            password: "qa-password-123".into(),
        })
        .unwrap();
    let dev_sess = portal.login("qa-author", "qa-password-123").unwrap();

    let v1_bytes = std::fs::read(&v1_pkg).unwrap();
    let draft = portal
        .create_or_update_draft(
            &dev_sess.token,
            &v1_bytes,
            DraftMetadata { changelog: "First release".into(), ..DraftMetadata::default() },
            &session.extensions.registry,
        )
        .unwrap();
    // Unapproved draft cannot be published or seen in public marketplace.
    assert!(portal.publish_submission(&dev_sess.token, &draft.id, &mut session.extensions.registry).is_err());
    let pre_catalog = session.execute("extensions.registry.list", json!({ "query": "mock" })).unwrap();
    assert_eq!(pre_catalog["listings"].as_array().unwrap().len(), 0);

    let submitted = portal.submit_for_review(&dev_sess.token, &draft.id, &session.extensions.registry).unwrap();
    assert_eq!(submitted.status, SubmissionStatus::Submitted);
    assert_eq!(session.execute("extensions.registry.list", json!({ "query": "mock" })).unwrap()["listings"].as_array().unwrap().len(), 0);

    portal.approve_submission(&admin_sess.token, &draft.id, true, &session.extensions.registry).unwrap();
    portal.publish_submission(&dev_sess.token, &draft.id, &mut session.extensions.registry).unwrap();
    session.extensions.registry.reload();

    let catalog = session
        .execute("extensions.registry.list", json!({ "query": "mock", "sort": "most-popular" }))
        .unwrap();
    assert_eq!(catalog["listings"].as_array().unwrap().len(), 1);
    let liked = session.execute("extensions.registry.like", json!({ "id": "org.qa.mock" })).unwrap();
    assert_eq!(liked["liked"], true);
    assert_eq!(liked["likes"], 1);

    session
        .execute(
            "extensions.registry.install",
            json!({ "id": "org.qa.mock", "grantPermissions": true }),
        )
        .unwrap();
    session
        .execute(
            "extensions.registry.review",
            json!({ "id": "org.qa.mock", "rating": 5, "title": "Great", "body": "Works cleanly" }),
        )
        .unwrap();
    session
        .execute(
            "extensions.registry.report",
            json!({ "id": "org.qa.mock", "reason": "Test report check" }),
        )
        .unwrap();

    // Render panel and verify authorized timeline query succeeds
    let tree = session
        .execute("extensions.panel.render", json!({ "id": "org.qa.mock", "panelId": "main" }))
        .unwrap();
    assert!(tree["root"][0]["text"].as_str().unwrap().starts_with("Mock #"));

    let query_ok = session
        .execute(
            "extensions.panel.event",
            json!({ "id": "org.qa.mock", "panelId": "main", "event": UiEvent::ButtonClicked { id: "query_timeline".into() } }),
        )
        .unwrap();
    assert_eq!(query_ok["root"][0]["text"], "TimelineOk=true:Denied=false");

    // Revoke `timelineRead`: host MUST deny subsequent `host.timeline.getInfo` call with -32010!
    session
        .execute(
            "extensions.permissions.set",
            json!({ "id": "org.qa.mock", "permission": Permission::TimelineRead, "granted": false }),
        )
        .unwrap();
    let query_denied = session
        .execute(
            "extensions.panel.event",
            json!({ "id": "org.qa.mock", "panelId": "main", "event": UiEvent::ButtonClicked { id: "query_timeline".into() } }),
        )
        .unwrap();
    assert_eq!(query_denied["root"][0]["text"], "TimelineOk=false:Denied=true");

    // Deliberately crash the extension process; FilmCraft session stays healthy & marks Faulted!
    let crash_res = session.execute(
        "extensions.panel.event",
        json!({ "id": "org.qa.mock", "panelId": "main", "event": UiEvent::ButtonClicked { id: "crash".into() } }),
    );
    assert!(crash_res.is_err());
    assert!(matches!(
        session.extensions.store.get("org.qa.mock").unwrap().runtime_status,
        RuntimeStatus::Faulted { .. }
    ));
    // FilmCraft itself continues editing cleanly after extension crash
    session.execute("file.newBin", json!({ "name": "PostCrashBin" })).unwrap();

    // Recover Faulted extension via `extensions.restart`
    session.execute("extensions.restart", json!({ "id": "org.qa.mock" })).unwrap();
    let recovered = session
        .execute("extensions.panel.render", json!({ "id": "org.qa.mock", "panelId": "main" }))
        .unwrap();
    assert!(recovered["root"][0]["text"].as_str().unwrap().starts_with("Mock #"));

    // Disable & Re-enable
    session.execute("extensions.disable", json!({ "id": "org.qa.mock" })).unwrap();
    assert!(!session.extensions.store.get("org.qa.mock").unwrap().enabled);
    assert!(
        session
            .execute("extensions.panel.render", json!({ "id": "org.qa.mock", "panelId": "main" }))
            .is_err()
    );
    session.execute("extensions.enable", json!({ "id": "org.qa.mock" })).unwrap();

    // Publish v1.1.0 through verified Developer Portal and update installed extension
    let v2_bytes = std::fs::read(&v2_pkg).unwrap();
    let v2_draft = portal
        .create_or_update_draft(
            &dev_sess.token,
            &v2_bytes,
            DraftMetadata { changelog: "v1.1".into(), ..DraftMetadata::default() },
            &session.extensions.registry,
        )
        .unwrap();
    portal.submit_for_review(&dev_sess.token, &v2_draft.id, &session.extensions.registry).unwrap();
    portal.approve_submission(&admin_sess.token, &v2_draft.id, true, &session.extensions.registry).unwrap();
    portal.publish_submission(&dev_sess.token, &v2_draft.id, &mut session.extensions.registry).unwrap();
    session.extensions.registry.reload();
    session
        .execute(
            "extensions.update",
            json!({ "id": "org.qa.mock", "grantPermissions": true }),
        )
        .unwrap();
    assert_eq!(session.extensions.store.get("org.qa.mock").unwrap().manifest.version, "1.1.0");

    // Invoke command
    let cmd_res = session
        .execute("extensions.command.invoke", json!({ "id": "org.qa.mock", "commandId": "ping" }))
        .unwrap();
    assert!(cmd_res.get("counter").is_some());

    // Uninstall completely
    session
        .execute("extensions.uninstall", json!({ "id": "org.qa.mock", "removeData": true }))
        .unwrap();
    assert!(session.extensions.store.get("org.qa.mock").is_none());
}

#[test]
fn incompatible_api_version_and_multi_fps_captions_and_real_extensions() {
    // 1. Version compatibility check
    assert!(check_compatibility(EXTENSION_API_VERSION, "99.0.0", None).is_err());
    assert!(check_compatibility(EXTENSION_API_VERSION, "1.0.0", Some("0.9.0")).is_err());

    let bad_manifest_json = json!({
        "schemaVersion": 1,
        "id": "org.bad.compat",
        "name": "Future Ext",
        "version": "1.0.0",
        "description": "Requires future API",
        "developer": { "name": "Test" },
        "apiVersion": { "min": "99.0.0" },
        "entrypoints": { "default": "bin/app" }
    })
    .to_string();
    let bad_manifest = ExtensionManifest::from_json_str(&bad_manifest_json).unwrap();
    assert!(bad_manifest.validate().is_err());

    // 2. Test real compiled `hello-timeline-ext` & `filmcraft-caption-generator` if binaries exist
    let root = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut session = Session::default();
    session.extensions.set_dir(&data_dir);

    for (rel_dir, ext_id, panel_id, expected_heading) in [
        ("examples/hello-timeline-ext", "org.filmcraft.examples.hello-timeline", "inspector", "Timeline Inspector"),
        ("extensions/filmcraft-caption-generator", "com.filmcraft.caption-generator", "main", "FilmCraft Caption Generator"),
    ] {
        let dir = root.join(rel_dir);
        let manifest_str = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
        let manifest = ExtensionManifest::from_json_str(&manifest_str).unwrap();
        let has_entry = manifest
            .resolve_entrypoint(std::env::consts::OS, std::env::consts::ARCH)
            .is_some_and(|rel| dir.join(rel).is_file());
        if has_entry {
            let pkg = tmp.path().join(format!("{ext_id}.fcex"));
            pack_extension(&dir, &pkg).unwrap();
            let mut store = ExtensionStore::default();
            store.set_dir(&data_dir);
            drop(store);

            session
                .extensions
                .store
                .install_fcex(&pkg, InstallSource::Package { file_name: format!("{ext_id}.fcex") }, true)
                .unwrap();

            session.execute("file.newSequence", json!({ "name": "LiveExtSeq", "fps": 29.97 })).unwrap();
            let rendered = session
                .execute("extensions.panel.render", json!({ "id": ext_id, "panelId": panel_id }))
                .unwrap();
            let rendered_json = rendered.to_string();
            assert!(
                rendered_json.contains(expected_heading),
                "{ext_id} panel did not contain `{expected_heading}`: {rendered_json}"
            );
            session.execute("extensions.disable", json!({ "id": ext_id })).unwrap();
        }
    }

    // 3. Caption synchronization across 23.976, 29.97, and 60 fps + unrelated track preservation + SRT/WebVTT
    for fps in [23.976, 29.97, 60.0] {
        session
            .execute("file.newSequence", json!({ "name": format!("Seq_{fps}"), "fps": fps }))
            .unwrap();
        let seq_id = session.state.active_sequence.unwrap();
        let media = session.media.clone();

        // Add unrelated video clip on V1 that must remain completely untouched
        session
            .edit("Add V1 clip", move |p, _| {
                let src = GeneratorSource::new(
                    Generator::BarsAndTone,
                    1920,
                    1080,
                    FrameRate::FPS_24,
                    Tick::from_seconds_f64(20.0),
                );
                let item = filmcraft_engine::demo::add_generator(p, &media, src, "ColorBars", Label::Iris, None);
                let clip = p
                    .make_track_item(
                        item,
                        TrackKind::Video,
                        Tick::from_seconds_f64(1.0),
                        TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(10.0)),
                        FrameRate::FPS_24,
                    )
                    .unwrap();
                p.sequence_mut(seq_id).unwrap().video_tracks[0].items.push(clip);
                Ok(())
            })
            .unwrap();

        let res = insert_captions_into_session(
            &mut session,
            InsertCaptionsParams {
                track_name: Some("Hinglish Captions".into()),
                track_id: None,
                language: "hinglish".into(),
                format: "Subtitle".into(),
                replace_track: false,
                style: None,
                cues: vec![
                    CaptionCueInput {
                        start_seconds: 1.5,
                        end_seconds: 3.25,
                        start_ticks: None,
                        end_ticks: None,
                        text: "Namaste doston!".into(),
                        speaker: Some("Host".into()),
                    },
                    CaptionCueInput {
                        start_seconds: 3.25,
                        end_seconds: 5.5,
                        start_ticks: None,
                        end_ticks: None,
                        text: "Aaj <mark>FilmCraft</mark> seekhte hain.".into(),
                        speaker: None,
                    },
                ],
                undo_label: Some(format!("Captions {fps}")),
            },
        )
        .unwrap();
        assert_eq!(res.inserted_count, 2);

        let q = session.active_sequence().unwrap();
        assert_eq!(q.video_tracks[0].items.len(), 1, "unrelated V1 clip altered");
        assert_eq!(q.caption_tracks[0].captions.len(), 2);

        // Export SRT & WebVTT via Session commands
        let srt_path = tmp.path().join(format!("out_{fps}.srt"));
        let vtt_path = tmp.path().join(format!("out_{fps}.vtt"));
        let track_id = q.caption_tracks[0].id.0;
        session
            .execute(
                "captions.export",
                json!({ "trackId": track_id, "path": srt_path.to_string_lossy(), "format": "srt" }),
            )
            .unwrap();
        session
            .execute(
                "captions.export",
                json!({ "trackId": track_id, "path": vtt_path.to_string_lossy(), "format": "vtt" }),
            )
            .unwrap();

        let srt = std::fs::read_to_string(&srt_path).unwrap();
        let vtt = std::fs::read_to_string(&vtt_path).unwrap();
        assert!(srt.contains("1\n") && srt.contains("Namaste doston!"));
        assert!(vtt.starts_with("WEBVTT") && vtt.contains("Namaste doston!"));

        // Undo & Redo
        session.execute("edit.undo", json!({})).unwrap();
        assert!(session.active_sequence().unwrap().caption_tracks.is_empty());
        session.execute("edit.redo", json!({})).unwrap();
        assert_eq!(session.active_sequence().unwrap().caption_tracks[0].captions.len(), 2);
    }

    // Stop any running extension hosts before TempDir cleans up
    session.shutdown();
}
