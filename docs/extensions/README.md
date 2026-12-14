# FilmCraft Extensions Ecosystem

FilmCraft includes an out-of-process, capability-sandboxed **Extensions Platform** (`v1.0.0`), an interactive **Extensions Manager & Local Marketplace**, an authenticated **Developer Portal** ([apps/filmcraft-ext-portal](../../apps/filmcraft-ext-portal)), a standalone Windows installer ([FilmCraft-Extensions-Setup.exe](../../installer/filmcraft-extensions-setup)), and the official **FilmCraft Caption Generator** extension ported from [Raunen](https://github.com/Zeyphers/raunen).

---

## Key Components

1. **Window → Extensions Menu & Quick-Access Submenu (`crates/ui-egui/src/menu_model.rs`, `header.rs`, `panels/extensions.rs`):**
   - **Placement:** Under **Window → Extensions** directly below **New Project Panel**, separated cleanly from **Project**, **Media Browser**, **Libraries**, **Info**, and **Effects**.
   - **Split interaction:**
     - **Hovering** over **Window → Extensions** opens the dynamic right-side submenu listing every installed extension with optional SVG/PNG icon, live status, and checkmark when enabled. Clicking an item toggles its enabled/disabled state independently, persists `extensions-state.json`, and safely closes disabled extension panels without affecting other extensions. If no extensions are installed, a disabled placeholder plus **Open Extensions Manager…** is shown.
     - **Clicking** **Extensions** directly opens the native **Extensions Manager** panel.

2. **Extensions Manager & Compact Marketplace (`crates/ui-egui/src/panels/extensions.rs`, `crates/extensions/src/registry.rs`):**
   - **Installed Tab:** Filter by All / Enabled / Disabled, inspect `.fcex` packages with explicit permission review before granting capabilities, toggle enable/disable, restart faulted processes, adjust per-extension settings, update from marketplace, or uninstall safely.
   - **Discover & Marketplace Tab (Two-Column Layout):**
     - **Left column:** Compact single-line rows displaying optional icon, truncated extension name, verified publisher indicator, compact download counter, and interactive **Like** toggle button, with real database-backed sorting (**Most Popular**, **Most Downloaded**, **Most Liked**, **Recently Updated**, **New Releases**), category filtering, search, and page navigation (`50` per page).
     - **Right column:** Prominent **Install** / **Update Available** / **Installed** / **Uninstall** action bar near the top, followed below by description, features, extracted `.fcex` screenshots, version/SHA-256 changelog, developer links, required permissions, reviews, and abuse reporting.
   - **Separation of Publishing:** Desktop in-app publishing tabs and unauthenticated `extensions.registry.submit` commands have been removed from the FilmCraft desktop app.

3. **Developer Portal & Submission Verification (`crates/extensions/src/portal.rs`, `apps/filmcraft-ext-portal`):**
   - Publishing uses a standalone web application & REST service (**FilmCraft Extension Developer Portal**, `filmcraft-ext-portal`).
   - Enforces developer registration & salted SHA-256 session authentication, reviewer/admin roles, 8-stage automated package validation (`manifest`, `package_structure`, `version`, `compatibility`, `permissions`, `dependencies`, `integrity`, `security_scan`), mandatory **Draft → Submitted → Under Review → Approved / Rejected → Published** workflow, rejection feedback, and strict filtering so only `Published` extensions appear in `/api/marketplace/catalog.json` and the desktop marketplace.
   - Note: Because no external hosted FilmCraft website repository (`getartcraft.com`) exists in this workspace (the `apps/filmcraft-web` crate is the wasm32 build of the editor), `apps/filmcraft-ext-portal` provides the runnable local/self-hostable Developer Portal backend & frontend ready to deploy alongside it.

4. **Standalone Windows Installer (`installer/filmcraft-extensions-setup`, `dist/installer/FilmCraft-Extensions-Setup.exe`):**
   - Built with `x86_64-pc-windows-gnu` (imports only standard Windows system DLLs — self-contained single `.exe`) using a native Win32 setup GUI + CLI automation mode.
   - Auto-detects FilmCraft via Windows Registry (`HKCU/HKLM\Software\FilmCraft`, `App Paths\filmcraft.exe`), standard install paths (`%LOCALAPPDATA%\Programs\ArtCraft\FilmCraft`, `%ProgramFiles%\ArtCraft\FilmCraft`), or manual **Browse…**, validates `filmcraft.exe` version via PE `VS_FIXEDFILEINFO`, refuses modification while `filmcraft.exe` is running, backs up replaced files to `.filmcraft-extensions-backup\initial\`, installs `filmcraft.exe`, `filmcraft-cli.exe`, `libunwind.dll` (required by LLVM-MinGW builds), and `extensions-registry\*.fcex`, verifies every SHA-256 hash with automatic rollback on failure, and supports **Install**, **Update**, **Repair**, **Verify**, and **Uninstall** while preserving user extensions and settings.

5. **FilmCraft Caption Generator (`extensions/filmcraft-caption-generator`):**
   - Independently packaged Raunen-based AI Caption Generator (`com.filmcraft.caption-generator`) with `whisper.cpp` / `Faster-Whisper` / `Whisper` support, English, Hindi (Devanagari/Roman), and Hinglish mixed-script options, interactive transcript review, presets, timeline timebase synchronization, and native FilmCraft captions + SRT/WebVTT export.

---

## Build & Run Commands

### Build FilmCraft Release + Standalone Installer (`FilmCraft-Extensions-Setup.exe`)
```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\build-extensions-installer.ps1
```
Installer output: `dist\installer\FilmCraft-Extensions-Setup.exe` (also embeds `filmcraft.exe`, `filmcraft-cli.exe`, `libunwind.dll`, and repacked `.fcex` packages in `dist\installer-payload\`).

Unattended CLI flags on `FilmCraft-Extensions-Setup.exe`:
```powershell
dist\installer\FilmCraft-Extensions-Setup.exe --detect --json
dist\installer\FilmCraft-Extensions-Setup.exe --dir "C:\Path\To\FilmCraft" --install --json
dist\installer\FilmCraft-Extensions-Setup.exe --dir "C:\Path\To\FilmCraft" --verify --json
dist\installer\FilmCraft-Extensions-Setup.exe --dir "C:\Path\To\FilmCraft" --repair --json
dist\installer\FilmCraft-Extensions-Setup.exe --dir "C:\Path\To\FilmCraft" --uninstall --json
```

### Run the Standalone Developer Portal Server
```powershell
cargo run -p filmcraft-ext-portal -- --bind 127.0.0.1:8787 --data-dir .\filmcraft-portal-data
```
Environment variables:
- `FILMCRAFT_PORTAL_BIND`: Listen address (default `127.0.0.1:8787`).
- `FILMCRAFT_PORTAL_DATA_DIR`: Portal accounts, staged `.fcex` packages, submissions, and public `registry/` directory (default `./filmcraft-portal-data`).
- `FILMCRAFT_PORTAL_ADMIN_PASS`: Bootstrap reviewer password (min 8 characters, default `filmcraft-admin-dev` for local dev).
- `FILMCRAFT_INSTALLER_PAYLOAD_DIR` / `FILMCRAFT_EXTENSIONS_SYSTEM_VERSION`: Override installer build payload directory and bundle version.
- `FILMCRAFT_INSTALL_DIR`: Override auto-detection path in `FilmCraft-Extensions-Setup.exe`.
