//! ClipSieve desktop application entry point.

use cs_core::Config;

fn main() -> eframe::Result {
    init_tracing();
    let cfg = load_config();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ClipSieve")
            .with_inner_size([1360.0, 840.0])
            .with_min_inner_size([960.0, 600.0]),
        // The window follows the Windows setting on start up; the settings page can
        // override it afterwards, and the override is remembered by egui itself.
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "ClipSieve",
        options,
        Box::new(move |cc| Ok(Box::new(cs_gui::ClipSieveApp::new(cc, cfg)))),
    )
}

/// Reads the configuration next to the executable, or the default one.
///
/// A missing file is not an error: the application runs on the documented defaults,
/// which is what a first launch looks like.
fn load_config() -> Config {
    let explicit = std::env::var_os("CLIPSIEVE_CONFIG").map(std::path::PathBuf::from);
    let candidate = explicit.or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("clipsieve.toml")))
    });
    if let Some(path) = candidate {
        if path.is_file() {
            match Config::load_or_create(&path) {
                Ok(cfg) => return cfg,
                Err(e) => eprintln!("cannot read {}: {e}; using defaults", path.display()),
            }
        }
    }
    Config::default()
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("clipsieve=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
