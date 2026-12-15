//! Hearth desktop client. One process, one window, a handful of threads.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod hotkeys;
mod net;
mod shortcut;
mod theme;
mod ui;
mod voice;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        vsync: true,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Hearth")
            .with_app_id("hearth")
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([880.0, 560.0])
            .with_icon(theme::window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "Hearth",
        options,
        Box::new(|cc| Ok(Box::new(app::HearthApp::new(cc)))),
    )
}
