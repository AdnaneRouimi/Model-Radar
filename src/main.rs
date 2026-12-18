//! Model Radar: a tiny, single-exe Windows desktop widget that tracks free,
//! promotional, deprecated and newly-paid models for OpenCode.
//!
//! No tray icon, no background service: closing the widget ends the process.

#![windows_subsystem = "windows"]

mod model;
mod pix;
mod platform;
mod render;
mod usage;
mod window;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--uninstall") {
        platform::unregister_startup();
        return;
    }

    // Register (or refresh) the HKCU Run autostart entry so the widget starts
    // with Windows. It always points at the current exe location.
    if !args.iter().any(|a| a == "--no-autostart") {
        platform::register_startup();
    }

    // Single instance: a second launch exits immediately.
    if platform::already_running() {
        return;
    }

    window::enable_dpi_awareness();
    window::run();
}
