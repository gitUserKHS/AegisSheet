//! AegisSheet desktop app. The window, Direct2D drawing and input live in `win`; `model` holds
//! everything that does not need Windows and is tested on every OS.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
// off Windows only the tests use the model, files and updater modules
#![cfg_attr(not(windows), allow(dead_code))]

mod files;
mod model;
mod nav;
mod reports;
mod settings;
mod updater;

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("aegis-gui runs on Windows only; use the aegis command line or aegis-mcp here.");
    std::process::exit(1);
}
