//! The `typesense-settings` binary: a small egui window for configuring the
//! daemon. Runs as its own process (launched from the tray) and communicates
//! with the daemon purely through the config/personalization/stats files.

use eframe::egui;
use typesense_app::settings_ui::SettingsApp;
use typesense_app::Paths;

fn main() -> anyhow::Result<()> {
    let paths = Paths::resolve()?;
    let app = SettingsApp::load(paths);

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([540.0, 480.0])
            .with_min_inner_size([420.0, 360.0])
            .with_title("TypeSense Settings"),
        ..Default::default()
    };

    eframe::run_native(
        "TypeSense Settings",
        native_options,
        Box::new(|_cc| Ok(Box::new(app))),
    )
    .map_err(|e| anyhow::anyhow!("failed to launch settings window: {e}"))?;
    Ok(())
}
