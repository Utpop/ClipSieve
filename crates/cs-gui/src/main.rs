//! ClipSieve desktop application entry point.

// A release build is a window, not a console program: without this attribute Windows
// opens a terminal behind the window that shows nothing and closes with it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// The application icon, embedded so a single .exe is a complete install.
const ICON_PNG: &[u8] = include_bytes!("../assets/clipsieve.png");

fn main() -> eframe::Result {
    // The window runs elevated because the data directory is rewritten constantly and the
    // atomic replace of session.json failed with Access is denied without it. The relaunch
    // is requested here rather than in the manifest so that cargo can still start the test
    // and example binaries, which a manifest would force to demand elevation too.
    // A silent self check: prints the elevation state and exits without opening a window,
    // so the shipped binary can be verified from a script while the desktop is in use.
    if std::env::var_os("CS_ELEVATE_CHECK").is_some() {
        println!(
            "elevated={} relaunch_marker={}",
            cs_elevate::is_elevated(),
            std::env::var_os(cs_elevate::NO_ELEVATE).is_some()
        );
        return Ok(());
    }
    if cs_elevate::elevate_once() == cs_elevate::Startup::Relaunch {
        return Ok(());
    }
    init_tracing();
    let (cfg, cfg_error) = cs_gui::config::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ClipSieve")
            .with_inner_size([1360.0, 840.0])
            .with_min_inner_size([960.0, 600.0])
            // The resource section gives the taskbar its icon; this sets the one the
            // window draws in its own title bar and in Alt+Tab.
            .with_icon(window_icon().unwrap_or_default()),
        // The window follows the Windows setting on start up; the settings page can
        // override it afterwards, and the session file remembers the choice.
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "ClipSieve",
        options,
        Box::new(move |cc| {
            let mut app = cs_gui::ClipSieveApp::new(cc, cfg);
            // A configuration file that could not be read is reported through the
            // window rather than a console the user never sees, and it must not
            // overwrite a session problem already recorded there.
            if let Some(error) = cfg_error {
                app.report_startup_error(error);
            }
            Ok(Box::new(app))
        }),
    )
}

/// Decodes the embedded icon for the window builder.
///
/// A failure is not worth reporting: the window opens with the system default icon,
/// which is what a missing icon looks like anyway.
fn window_icon() -> Option<std::sync::Arc<egui::IconData>> {
    let image = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(std::sync::Arc::new(egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    }))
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
