// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui;

fn main() -> eframe::Result {
    streamxt::activity::install_file_logger();
    streamxt::install_crypto();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("StreamXT")
            .with_inner_size([1320.0, 860.0])
            .with_min_inner_size([1040.0, 700.0]),
        // Keep the UI's own GPU use minimal: no MSAA, no depth/stencil buffers.
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    };
    eframe::run_native("StreamXT", options, Box::new(|cc| Ok(Box::new(gui::App::new(cc)))))
}
