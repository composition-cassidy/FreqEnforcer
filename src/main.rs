#![windows_subsystem = "windows"] // no console window behind the editor

use eframe::egui;
use freqenforcer::app::App;

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("the bundled icon is a PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1360.0, 800.0]).with_min_inner_size([960.0, 560.0]).with_decorations(false).with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "FreqEnforcer",
        options,
        Box::new(|cc| {
            let mut app = App::new(cc);
            if let Some(path) = std::env::args_os().nth(1) {
                app.open(path.into());
            }
            Ok(Box::new(app))
        }),
    )
}
