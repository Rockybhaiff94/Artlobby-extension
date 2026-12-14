//! Standalone FilmCraft Extension Developer Portal server.
//!
//! Run with:
//! `cargo run -p filmcraft-ext-portal -- --bind 127.0.0.1:8787 --data-dir ./portal-data`

mod server;

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use server::{PortalState, serve};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bind = arg_value(&args, "--bind")
        .or_else(|| std::env::var("FILMCRAFT_PORTAL_BIND").ok())
        .unwrap_or_else(|| "127.0.0.1:8787".to_string());
    let data_dir = arg_value(&args, "--data-dir")
        .or_else(|| std::env::var("FILMCRAFT_PORTAL_DATA_DIR").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./filmcraft-portal-data"));
    let admin_pass = std::env::var("FILMCRAFT_PORTAL_ADMIN_PASS")
        .ok()
        .filter(|s| s.len() >= 8)
        .or_else(|| Some("filmcraft-admin-dev".to_string()));

    let state = match PortalState::open(&data_dir, admin_pass.as_deref()) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => {
            eprintln!("filmcraft-ext-portal: failed to open data dir {}: {e}", data_dir.display());
            std::process::exit(1);
        }
    };
    let listener = match TcpListener::bind(&bind) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("filmcraft-ext-portal: failed to bind `{bind}`: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "FilmCraft Developer Portal listening on http://{bind} (data dir: {})",
        data_dir.display()
    );
    if let Err(e) = serve(listener, state) {
        eprintln!("filmcraft-ext-portal: server error: {e}");
        std::process::exit(1);
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}
