// Echo - Copyright (C) 2026 Bogzies and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Echo: free game capture for Windows. (The Rust version.)
#![windows_subsystem = "windows"]
mod app;
mod audio;
mod config;
mod copies;
mod fly;
mod hdr;
mod img;
mod installer;
mod lines;
mod media;
mod native;
mod net;
mod nvenc;
mod overlay;
mod played;
mod recorder;
mod report;
mod rise;
mod settings;
mod stage;
#[cfg(not(feature = "ship"))]
mod tests;
mod text;
mod theme;
mod toast;
mod tray;
mod ts;
mod unstick;
mod win;

use windows_sys::Win32::UI::HiDpi::*;

fn main() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) };
    if std::env::args().nth(1).as_deref() == Some("--capture") {
        return native::run();
    }
    if std::env::args().nth(1).as_deref() == Some("--installer") {
        std::process::exit(installer::run());
    }
    #[cfg(not(feature = "ship"))]
    if std::env::args().nth(1).as_deref() == Some("--recorder") {
        return tests::recorder();
    }
    if !win::first_copy() {
        // already running: ask it to show its own notice in the corner, then quit
        if !win::tell_running_copy() {
            win::message_box(&format!("{} is already running (look for it in the system tray).", config::APP));
        }
        return;
    }
    std::panic::set_hook(Box::new(|p| error!("something went wrong: {p}\n{}", std::backtrace::Backtrace::force_capture())));
    win::register_class();
    info!("{} {} starts", config::APP, config::VERSION);
    if let Some(mut a) = app::App::new() {
        a.run();
    }
    info!("closed");
    std::process::exit(0); // (don't wait for idle background threads)
}
