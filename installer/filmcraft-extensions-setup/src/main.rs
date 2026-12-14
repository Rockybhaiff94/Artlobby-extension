//! Standalone `FilmCraft-Extensions-Setup.exe` entry point (native Windows GUI + unattended CLI).

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod detect;
#[cfg(windows)]
mod gui;
mod ops;
mod payload;
mod pe_version;

use std::path::PathBuf;

use detect::{InstallStatus, auto_detect};
use ops::{OpOptions, install_or_update, uninstall, verify_installation};
use payload::PayloadBundle;

const HELP: &str = "\
FilmCraft-Extensions-Setup.exe — Standalone FilmCraft Extensions System Installer

USAGE:
  FilmCraft-Extensions-Setup.exe              Launch graphical setup wizard
  FilmCraft-Extensions-Setup.exe [OPTIONS]    Run unattended CLI mode

OPTIONS:
  --detect               Auto-detect FilmCraft installation and status
  --install              Install or update the Extensions System
  --repair               Repair missing or corrupted Extensions System files
  --uninstall            Uninstall Extensions System & restore original files
  --verify               Verify SHA-256 integrity of installed files
  --dir <path>           Specify FilmCraft installation directory manually
  --ignore-running       Skip running filmcraft.exe check (for offline tests)
  --json                 Print machine-readable JSON report
  --help, -h             Show this help message
";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 1 {
        let bundle = match PayloadBundle::embedded() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("setup error: {e}");
                std::process::exit(1);
            }
        };
        #[cfg(windows)]
        std::process::exit(gui::run_gui(bundle, None));
        #[cfg(not(windows))]
        {
            eprintln!("{HELP}");
            std::process::exit(0);
        }
    }

    attach_parent_console_if_needed();
    std::process::exit(run_cli(&args));
}

fn run_cli(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return 0;
    }

    let json_out = args.iter().any(|a| a == "--json");
    let explicit_dir = arg_value(args, "--dir").map(PathBuf::from);
    let ignore_running = args.iter().any(|a| a == "--ignore-running");

    let bundle = match PayloadBundle::embedded() {
        Ok(b) => b,
        Err(e) => return fail(json_out, e),
    };
    let detected = auto_detect(explicit_dir.as_deref(), &bundle.manifest);

    if args.iter().any(|a| a == "--detect") {
        if json_out {
            println!("{}", serde_json::to_string_pretty(&detected).unwrap_or_default());
        } else if detected.found {
            println!("Found FilmCraft at: {}", detected.install_dir.display());
            println!("Version: {} ({})", detected.filmcraft_version.as_deref().unwrap_or("unknown"), detected.compatibility_reason);
            println!("Status: {:?}", detected.status);
        } else {
            println!("FilmCraft installation not found. Please install FilmCraft first.");
        }
        return i32::from(!detected.found);
    }

    if args.iter().any(|a| a == "--verify") {
        if !detected.found {
            return fail(json_out, "FilmCraft installation not found. Please install FilmCraft first.");
        }
        let rep = verify_installation(&detected.install_dir, &bundle.manifest);
        if json_out {
            println!("{}", serde_json::to_string_pretty(&rep).unwrap_or_default());
        } else if rep.valid {
            println!("Verification passed ({} files checked).", rep.checked_files);
        } else {
            eprintln!("Verification failed: {}", rep.missing_or_corrupt.join(", "));
        }
        return i32::from(!rep.valid);
    }

    let opts = OpOptions {
        ignore_running_check: ignore_running,
        inject_fail_after_files: None,
    };

    if args.iter().any(|a| a == "--uninstall") {
        return match uninstall(&detected, opts) {
            Ok(rep) => ok_report(json_out, &rep),
            Err(e) => fail(json_out, e),
        };
    }

    if args.iter().any(|a| a == "--repair" || a == "--install" || a == "--update") {
        let action = if args.iter().any(|a| a == "--repair") {
            "repair"
        } else if matches!(detected.status, InstallStatus::UpdateAvailable { .. }) {
            "update"
        } else {
            "install"
        };
        return match install_or_update(&bundle, &detected, action, opts) {
            Ok(rep) => ok_report(json_out, &rep),
            Err(e) => fail(json_out, e),
        };
    }

    // `--dir` alone launches GUI pre-targeted to that folder.
    if explicit_dir.is_some() {
        #[cfg(windows)]
        return gui::run_gui(bundle, explicit_dir);
    }

    fail(json_out, "unknown or missing action flag (use --help)")
}

fn ok_report(json_out: bool, rep: &ops::OperationReport) -> i32 {
    if json_out {
        println!("{}", serde_json::to_string_pretty(rep).unwrap_or_default());
    } else {
        println!("{}", rep.message);
    }
    0
}

fn fail(json_out: bool, err: impl Into<String>) -> i32 {
    let msg = err.into();
    if json_out {
        println!("{}", serde_json::json!({ "success": false, "error": msg }));
    } else {
        eprintln!("Error: {msg}");
    }
    1
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn attach_parent_console_if_needed() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
