//! Native Win32 Setup GUI (Vencord-style zero-dependency standalone installer window).

#![cfg(windows)]

use std::cell::RefCell;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, HGDIOBJ};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BS_PUSHBUTTON, BM_CLICK, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, ES_MULTILINE, ES_READONLY,
    ES_AUTOVSCROLL, GetMessageW, GetWindowTextLengthW, GetWindowTextW, IDC_ARROW, LoadCursorW,
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MSG, MessageBoxW, PostQuitMessage, RegisterClassW,
    SW_SHOW, SendMessageW, SetWindowTextW, ShowWindow, TranslateMessage, WM_COMMAND, WM_CREATE,
    WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_DISABLED, WS_EX_CLIENTEDGE,
    WS_OVERLAPPED, WS_SYSMENU, WS_CAPTION, WS_MINIMIZEBOX, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::detect::{DetectedInstallation, InstallStatus, auto_detect};
use crate::ops::{OpOptions, install_or_update, uninstall, verify_installation};
use crate::payload::PayloadBundle;

const ID_PATH_EDIT: i32 = 101;
const ID_BROWSE_BTN: i32 = 102;
const ID_DETECT_BTN: i32 = 103;
const ID_STATUS_LOG: i32 = 104;
const ID_INSTALL_BTN: i32 = 105;
const ID_REPAIR_BTN: i32 = 106;
const ID_VERIFY_BTN: i32 = 107;
const ID_UNINSTALL_BTN: i32 = 108;
const ID_ADMIN_BTN: i32 = 109;
const ID_CLOSE_BTN: i32 = 110;

struct GuiState {
    bundle: PayloadBundle,
    detected: DetectedInstallation,
    path_edit: HWND,
    log_edit: HWND,
    install_btn: HWND,
    repair_btn: HWND,
    verify_btn: HWND,
    uninstall_btn: HWND,
    admin_btn: HWND,
}

thread_local! {
    static STATE: RefCell<Option<GuiState>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn run_gui(bundle: PayloadBundle, initial_dir: Option<PathBuf>) -> i32 {
    let detected = auto_detect(initial_dir.as_deref(), &bundle.manifest);
    STATE.with(|cell| {
        *cell.borrow_mut() = Some(GuiState {
            bundle,
            detected,
            path_edit: std::ptr::null_mut(),
            log_edit: std::ptr::null_mut(),
            install_btn: std::ptr::null_mut(),
            repair_btn: std::ptr::null_mut(),
            verify_btn: std::ptr::null_mut(),
            uninstall_btn: std::ptr::null_mut(),
            admin_btn: std::ptr::null_mut(),
        });
    });

    let class_name = wide("FilmCraftExtensionsSetupWnd");
    let title = wide("FilmCraft Extensions Installer");
    // SAFETY: registers standard Win32 window class and runs message loop cleanly on main thread.
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE;
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            640,
            440,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return 1;
        }
        ShowWindow(hwnd, SW_SHOW);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            unsafe { create_controls(hwnd) };
            refresh_ui();
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            handle_command(hwnd, id);
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn create_controls(hwnd: HWND) {
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };

    let make = |class: &str, text: &str, style: u32, ex_style: u32, x: i32, y: i32, w: i32, h: i32, id: i32| -> HWND {
        let cw = wide(class);
        let tw = wide(text);
        let ctrl = unsafe {
            CreateWindowExW(
                ex_style,
                cw.as_ptr(),
                tw.as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                w,
                h,
                hwnd,
                id as usize as _,
                hinst,
                std::ptr::null(),
            )
        };
        unsafe { SendMessageW(ctrl, WM_SETFONT, font as usize, 1) };
        ctrl
    };

    make("STATIC", "FilmCraft Extensions System Setup (v1.0.0) — Install, Update, Repair, or Uninstall", 0, 0, 18, 14, 590, 22, 0);
    make("STATIC", "FilmCraft Install Directory:", 0, 0, 18, 44, 240, 18, 0);
    let path_edit = make("EDIT", "", WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, 18, 66, 400, 26, ID_PATH_EDIT);
    make("BUTTON", "Browse…", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 426, 66, 86, 26, ID_BROWSE_BTN);
    make("BUTTON", "Auto-Detect", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 520, 66, 92, 26, ID_DETECT_BTN);

    let log_edit = make(
        "EDIT",
        "",
        WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32,
        WS_EX_CLIENTEDGE,
        18,
        104,
        594,
        236,
        ID_STATUS_LOG,
    );

    let install_btn = make("BUTTON", "Install Extensions", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 18, 354, 134, 30, ID_INSTALL_BTN);
    let repair_btn = make("BUTTON", "Repair", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 160, 354, 82, 30, ID_REPAIR_BTN);
    let verify_btn = make("BUTTON", "Verify", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 250, 354, 78, 30, ID_VERIFY_BTN);
    let uninstall_btn = make("BUTTON", "Uninstall", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 336, 354, 86, 30, ID_UNINSTALL_BTN);
    let admin_btn = make("BUTTON", "Run as Admin", WS_TABSTOP | BS_PUSHBUTTON as u32 | WS_DISABLED, 0, 430, 354, 102, 30, ID_ADMIN_BTN);
    make("BUTTON", "Close", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, 540, 354, 72, 30, ID_CLOSE_BTN);

    STATE.with(|cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            st.path_edit = path_edit;
            st.log_edit = log_edit;
            st.install_btn = install_btn;
            st.repair_btn = repair_btn;
            st.verify_btn = verify_btn;
            st.uninstall_btn = uninstall_btn;
            st.admin_btn = admin_btn;
        }
    });
    let _ = (BM_CLICK, std::ptr::null::<HGDIOBJ>());
}

fn set_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    unsafe { SetWindowTextW(hwnd, w.as_ptr()) };
}

fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string()
    }
}

fn refresh_ui() {
    STATE.with(|cell| {
        let guard = cell.borrow();
        let Some(st) = guard.as_ref() else { return };
        let d = &st.detected;
        set_text(st.path_edit, &d.install_dir.display().to_string());

        let status_line = match &d.status {
            InstallStatus::NotInstalled => "Extensions System: Not installed".to_string(),
            InstallStatus::Installed { version } => format!("Extensions System: Installed (v{version})"),
            InstallStatus::UpdateAvailable { installed_version, available_version } => {
                format!("Extensions System: Update available (v{installed_version} -> v{available_version})")
            }
            InstallStatus::Incomplete { version, missing_or_corrupt } => {
                format!("Extensions System: Incomplete (v{version}, {} missing/corrupt files)", missing_or_corrupt.len())
            }
        };

        let mut summary = if d.found {
            format!(
                "FilmCraft detected via {}\r\nInstall directory: {}\r\nUser data directory: {}\r\nFilmCraft version: {} ({})\r\n{}\r\nRunning check: {}\r\nPermissions: {}",
                d.detection_source,
                d.install_dir.display(),
                d.data_dir.display(),
                d.filmcraft_version.as_deref().unwrap_or("Unknown"),
                d.compatibility_reason,
                status_line,
                if d.filmcraft_running { "WARNING: filmcraft.exe is running — please close it first!" } else { "Ready (FilmCraft closed)" },
                if d.needs_admin { "Administrator elevation required for this directory" } else { "Writable" },
            )
        } else {
            "FilmCraft installation not found. Please install FilmCraft first.\r\n\r\nUse Browse… to select your FilmCraft installation directory manually.".to_string()
        };
        summary.push_str("\r\n\r\nClick an action below to proceed.");
        set_text(st.log_edit, &summary);

        let install_label = match &d.status {
            InstallStatus::UpdateAvailable { .. } => "Update Extensions",
            _ => "Install Extensions",
        };
        set_text(st.install_btn, install_label);

        let can_write = d.found && d.compatible && !d.filmcraft_running && !d.needs_admin;
        let is_installed = !matches!(d.status, InstallStatus::NotInstalled);
        unsafe {
            EnableWindow(st.install_btn, i32::from(can_write));
            EnableWindow(st.repair_btn, i32::from(can_write && is_installed));
            EnableWindow(st.verify_btn, i32::from(d.found && is_installed));
            EnableWindow(st.uninstall_btn, i32::from(can_write && is_installed));
            EnableWindow(st.admin_btn, i32::from(d.found && d.needs_admin));
        }
    });
}

fn append_status(msg: &str) {
    STATE.with(|cell| {
        if let Some(st) = cell.borrow().as_ref() {
            set_text(st.log_edit, msg);
        }
    });
}

fn msg_box(hwnd: HWND, title: &str, body: &str, err: bool) {
    let tw = wide(title);
    let bw = wide(body);
    let flags = MB_OK | if err { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe { MessageBoxW(hwnd, bw.as_ptr(), tw.as_ptr(), flags) };
}

fn browse_folder(hwnd: HWND) -> Option<PathBuf> {
    let title = wide("Select FilmCraft Installation Folder (containing filmcraft.exe)");
    let mut display_name = [0u16; 260];
    let bi = BROWSEINFOW {
        hwndOwner: hwnd,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
        if ok == 0 {
            return None;
        }
        let end = path_buf.iter().position(|&c| c == 0).unwrap_or(path_buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&path_buf[..end])))
    }
}

fn handle_command(hwnd: HWND, id: i32) {
    match id {
        ID_BROWSE_BTN => {
            if let Some(dir) = browse_folder(hwnd) {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.detected = auto_detect(Some(&dir), &st.bundle.manifest);
                    }
                });
                refresh_ui();
            }
        }
        ID_DETECT_BTN => {
            let typed = STATE.with(|c| c.borrow().as_ref().map(|s| get_text(s.path_edit))).unwrap_or_default();
            let manual = if typed.is_empty() { None } else { Some(PathBuf::from(typed)) };
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let probe = auto_detect(None, &st.bundle.manifest);
                    st.detected = if probe.found {
                        probe
                    } else if let Some(m) = manual.as_deref() {
                        auto_detect(Some(m), &st.bundle.manifest)
                    } else {
                        probe
                    };
                }
            });
            refresh_ui();
        }
        ID_INSTALL_BTN | ID_REPAIR_BTN => {
            let action = if id == ID_REPAIR_BTN { "repair" } else { "install" };
            let res = STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let st = guard.as_mut().expect("state");
                let r = install_or_update(&st.bundle, &st.detected, action, OpOptions::default());
                if r.is_ok() {
                    st.detected = auto_detect(Some(&st.detected.install_dir), &st.bundle.manifest);
                }
                r
            });
            match res {
                Ok(rep) => {
                    refresh_ui();
                    append_status(&format!(
                        "{}\r\nFiles installed & verified: {}\r\nUser data preserved in: {}",
                        rep.message,
                        rep.files_processed,
                        rep.data_dir.display()
                    ));
                    msg_box(hwnd, "FilmCraft Extensions Setup", &rep.message, false);
                }
                Err(e) => {
                    append_status(&format!("Error: {e}"));
                    msg_box(hwnd, "FilmCraft Extensions Setup Error", &e, true);
                }
            }
        }
        ID_VERIFY_BTN => {
            let rep = STATE.with(|cell| {
                let g = cell.borrow();
                let st = g.as_ref().expect("state");
                verify_installation(&st.detected.install_dir, &st.bundle.manifest)
            });
            if rep.valid {
                let m = format!("Verification passed ({} files checked, all SHA-256 hashes valid).", rep.checked_files);
                append_status(&m);
                msg_box(hwnd, "Verification Passed", &m, false);
            } else {
                let m = format!("Missing or corrupt files:\r\n{}", rep.missing_or_corrupt.join("\r\n"));
                append_status(&m);
                msg_box(hwnd, "Verification Found Issues", &m, true);
            }
        }
        ID_UNINSTALL_BTN => {
            let res = STATE.with(|cell| {
                let mut g = cell.borrow_mut();
                let st = g.as_mut().expect("state");
                let r = uninstall(&st.detected, OpOptions::default());
                if r.is_ok() {
                    st.detected = auto_detect(Some(&st.detected.install_dir), &st.bundle.manifest);
                }
                r
            });
            match res {
                Ok(rep) => {
                    refresh_ui();
                    append_status(&rep.message);
                    msg_box(hwnd, "Uninstall Complete", &rep.message, false);
                }
                Err(e) => {
                    append_status(&format!("Error: {e}"));
                    msg_box(hwnd, "Uninstall Failed", &e, true);
                }
            }
        }
        ID_ADMIN_BTN => {
            if let Ok(exe) = std::env::current_exe() {
                let op = wide("runas");
                let file = wide(&exe.to_string_lossy());
                unsafe {
                    ShellExecuteW(hwnd, op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOW);
                    DestroyWindow(hwnd);
                }
            }
        }
        ID_CLOSE_BTN => unsafe { DestroyWindow(hwnd); },
        _ => {}
    }
}
