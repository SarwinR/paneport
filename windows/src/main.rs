//! Paneport Receiver: shows a Mac's Paneport virtual displays fullscreen on this PC's monitors,
//! with lower delay than the browser page.
//!
//! A small window (crate::ui) finds the Mac, pairs with it and chooses monitors; a tray icon
//! keeps it reachable while hidden. Threads per display: network (WebSocket, encryption, clock
//! sync, stats) → decoder (Media Foundation H.264) → renderer (Direct3D 11, flip model, in its
//! own fullscreen window). Pointer updates go straight from the network thread to the
//! renderer, so the pointer never waits for video.

// A window app: no console window behind it. Problems go to the log (crate::log).
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
#[macro_use]
mod log;

mod crypto;
mod discovery;
mod input;
mod protocol;

#[cfg(windows)]
mod api;
#[cfg(windows)]
mod config;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod monitors;
#[cfg(windows)]
mod renderer;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod update;

#[cfg(not(windows))]
fn main() {
    eprintln!("Paneport Receiver runs on Windows. On other systems, use the browser page.");
}

#[cfg(windows)]
fn main() {
    use eframe::egui;

    update::remove_leftovers();
    log!("Paneport Receiver {} started", update::OUR_VERSION);
    let (width, height, rgba) = tray::icon_pixels(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Paneport Receiver")
            .with_inner_size([600.0, 560.0])
            .with_min_inner_size([460.0, 360.0])
            .with_icon(egui::IconData { rgba, width, height }),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Paneport Receiver",
        options,
        Box::new(|cc| Ok(Box::new(ui::ReceiverApp::new(cc.egui_ctx.clone())))),
    );
    if let Err(e) = result {
        log!("The window couldn't open: {e}");
        std::process::exit(1);
    }
}
