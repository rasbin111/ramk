#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod buffer;
mod colour;
mod config;
mod editor;
mod explorer;
mod features;
mod format;
mod lsp;
mod picker;
mod recent;
mod terminal;

fn main() -> eframe::Result {
    let files: Vec<_> = std::env::args_os().skip(1).map(Into::into).collect();
    eframe::run_native(
        "ramk",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([1000.0, 700.0])
                .with_app_id("ramk"),
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(editor::Editor::new(&cc.egui_ctx, files)))),
    )
}
