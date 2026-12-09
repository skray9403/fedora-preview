//! Dual-mode GTK4 + Libadwaita entry point for Fedora Preview.

pub mod model3d;
pub mod state;

#[cfg(feature = "gui")]
mod ui;

#[cfg(feature = "gui")]
fn main() -> libadwaita::glib::ExitCode {
    use libadwaita as adw;
    use adw::prelude::*;

    let app = adw::Application::builder()
        .application_id("io.github.fedora_preview.App")
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_activate(|app| ui::build_ui(app, None));
    app.connect_open(|app, files, _| {
        let path = files.first().and_then(|f| f.path());
        ui::build_ui(app, path);
    });

    app.run()
}

#[cfg(not(feature = "gui"))]
fn main() {
    eprintln!("preview-app built without `gui` feature; enable `--features gui` on Fedora.");
}
