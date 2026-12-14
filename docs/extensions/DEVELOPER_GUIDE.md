# FilmCraft Extension Developer & Publishing Guide

## 1. Architecture Overview

FilmCraft runs third-party extensions **out-of-process** via JSON-RPC over stdio (`crates/extension-api` + `crates/extensions::host`), isolating the editor from extension crashes (`RuntimeStatus::Faulted` + clean process restart).

- **API Crate (`filmcraft-extension-api`):** Defines `ExtensionManifest` (including optional `icon`, `screenshots`, `features`, `categories`, `permissions`, `panels`, `commands`, `settings`), `ExtensionCategory`, `Permission`, and IPC requests/notifications (`host.timeline.getInfo`, `host.media.list`, `host.audio.extractSelection`, `host.captions.insert`, `host.captions.export`, `host.settings.*`, `host.notify`).
- **SDK (`sdk/filmcraft-ext-sdk`):** Safe ergonomic Rust SDK for third-party developers, with starter template in `sdk/templates/basic-rust-extension` and example in `examples/hello-timeline-ext`.
- **Desktop Menu & UI Integration:**
  - Installed extensions automatically appear in **Window → Extensions** with their manifest `name`, optional `icon` (bundled SVG `"icon:<name>"` or relative PNG path inside the `.fcex` package), and enabled checkmark.
  - Panels registered in `manifest.json` (`panels`) open dynamically inside FilmCraft and auto-close cleanly if the user disables or uninstalls the extension.

---

## 2. Scaffolding, Validating, and Packaging (`.fcex`)

Use `filmcraft-cli ext` for local development and packaging:

```powershell
# 1. Create a new extension project
filmcraft-cli ext init .\my-extension --id com.example.my-ext --name "My Extension"

# 2. Build your binary and copy it (plus any required runtime DLLs) into bin\
cargo build --release --manifest-path .\my-extension\Cargo.toml

# 3. Validate manifest, compatibility, and entrypoints
filmcraft-cli ext validate .\my-extension

# 4. Pack into a checksum-verified .fcex archive
filmcraft-cli ext pack .\my-extension --out .\my-ext-1.0.0.fcex

# 5. Inspect archive metadata and SHA-256
filmcraft-cli ext inspect .\my-ext-1.0.0.fcex
```

### Packaging Tips for Windows
- Add `"icon"` (`"icon:captions"` or relative `"assets/icon.png"`), `"features"` (`["..."]`), and optional `"screenshots"` (`[{ "path": "assets/preview.png", "caption": "..." }]`) in `manifest.json` so Marketplace listings display rich details.
- Never use plaintext `http://` (except `localhost` / `127.0.0.1`) in `homepage` or `repository`, or declare wildcard (`*`) hosts in `NetworkAccess` — automated portal security scanning rejects both.
- If compiling with `x86_64-pc-windows-gnullvm`, bundle `libunwind.dll` inside `bin\` alongside your `.exe`, or compile with static `x86_64-pc-windows-gnu`.

---

## 3. Publishing Through the FilmCraft Developer Portal

Direct in-app publishing from the FilmCraft desktop UI is intentionally disabled (`extensions.registry.submit` was removed). All public marketplace releases flow through the **Developer Portal** (`apps/filmcraft-ext-portal`):

### Publishing States
`Draft` → `Submitted` → `UnderReview` → `Approved` (or `Rejected` with explicit reason) → `Published`

### 8-Stage Automated Validation (`filmcraft_extensions::portal::verify_package_submission`)
1. `manifest`: Schema, reverse-DNS ID, SemVer, API version ranges, safe relative paths.
2. `package_structure`: Verifies `checksums.json`, platform entrypoints, icon, and screenshot assets exist inside `.fcex`.
3. `version`: Ensures valid SemVer strictly newer than any already-published version of the same extension ID.
4. `compatibility`: Checks `EXTENSION_API_VERSION` range (`min`..`max`).
5. `permissions`: Deduplicates permissions, blocks wildcards in `NetworkAccess`/`ProcessSpawn`, flags `High` risk permissions for reviewer inspection.
6. `dependencies`: Checks non-empty entrypoint binaries and native executable signatures (`MZ`, ELF, Mach-O, `#!`).
7. `integrity`: Verifies package-level SHA-256 and per-file `checksums.json`.
8. `security_scan`: Rejects extension ID hijacking across developer accounts, plaintext `http://` external URLs, unsafe archive paths, and suspicious script patterns.

### HTTP Portal API Summary (`apps/filmcraft-ext-portal`)
- `POST /api/auth/register` & `POST /api/auth/login` — Developer account creation and Bearer session authentication.
- `POST /api/submissions/draft` — Authenticated `.fcex` package upload (`Draft`).
- `POST /api/submissions/<id>/submit` — Runs 8-stage validation and enters the review queue (`Submitted`).
- `GET /api/admin/queue`, `POST /api/admin/submissions/<id>/review|approve|reject` — Admin-only review, approval, or rejection with written feedback.
- `POST /api/submissions/<id>/publish` — Strictly requires `Approved` status; re-verifies SHA-256 and promotes into public catalog.
- `GET /api/marketplace/catalog.json` — Public catalog endpoint returning exclusively `Published` extensions (importable via `extensions.registry.sync`).
