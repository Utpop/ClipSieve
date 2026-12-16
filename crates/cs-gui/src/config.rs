//! Where the configuration lives and how it is read and written.
//!
//! The window needs the same answer as the command line tool: a file next to the
//! executable, or the one named by `CLIPSIEVE_CONFIG`. Keeping the resolution in one
//! place means the settings page writes to the file the next launch reads, which is
//! the only way an edit made in the interface survives a restart.

use std::path::PathBuf;

use cs_core::Config;

/// Environment variable that overrides the configuration path.
pub const ENV_VAR: &str = "CLIPSIEVE_CONFIG";

/// Name of the configuration file next to the executable.
pub const FILE_NAME: &str = "clipsieve.toml";

/// Resolves the configuration path, or None when the executable directory is
/// unknown.
#[must_use]
pub fn path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os(ENV_VAR) {
        return Some(PathBuf::from(explicit));
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(FILE_NAME)))
}

/// Reads the configuration, falling back to the defaults.
///
/// A missing file is not an error: a first launch runs on the documented defaults.
/// A file that cannot be parsed is reported and then ignored for the same reason a
/// corrupt session is: refusing to open the window over a stray character in a
/// preferences file helps nobody.
#[must_use]
pub fn load() -> (Config, Option<String>) {
    let (mut cfg, error) = match path() {
        Some(path) if path.is_file() => match Config::load_or_create(&path) {
            Ok(cfg) => (cfg, None),
            Err(e) => {
                // The unreadable file is kept beside the original before the defaults take
                // over: the settings page writes the configuration back on every edit, so a
                // broken file would otherwise be replaced by defaults and the user's own
                // values lost for good. Keeping a copy means they can still be repaired by
                // hand.
                let backup = path.with_extension("toml.broken");
                let kept = std::fs::copy(&path, &backup).is_ok();
                let note = if kept {
                    format!("（原文件已保存为 {}）", backup.display())
                } else {
                    String::new()
                };
                (
                    Config::default(),
                    Some(format!(
                        "{} 无法读取: {e}，已使用默认配置{note}",
                        path.display()
                    )),
                )
            }
        },
        _ => (Config::default(), None),
    };
    adopt_downloaded(&mut cfg);
    if cfg.ai.enabled && !ai_components_ready(&cfg) {
        cfg.ai.enabled = false;
    }
    (cfg, error)
}

/// Fills in the paths of components the settings page downloaded.
///
/// A download writes both the configuration and the files, so on the normal path the
/// paths are already set. This covers the case where the configuration file could not
/// be written (a read-only folder) or was reset: the files are still in the data
/// directory, and finding them again means the user does not have to download them a
/// second time.
pub fn adopt_downloaded(cfg: &mut Config) {
    let data = cs_store::DataDirs::platform_default();
    let tools = data.root.join("tools");
    if cfg.media.ffmpeg_path.as_ref().is_none_or(|p| !p.is_file()) {
        let found = tools.join("ffmpeg.exe");
        if found.is_file() {
            cfg.media.ffmpeg_path = Some(found);
        }
    }
    if cfg.media.ffprobe_path.as_ref().is_none_or(|p| !p.is_file()) {
        let found = tools.join("ffprobe.exe");
        if found.is_file() {
            cfg.media.ffprobe_path = Some(found);
        }
    }
    let ai = data.ai_dir();
    if cfg.ai.runtime_path.as_ref().is_none_or(|p| !p.is_file()) {
        let found = ai.join(cs_pipeline::components::ORT_FILE);
        if found.is_file() {
            cfg.ai.runtime_path = Some(found);
        }
    }
    if cfg.ai.model_path.as_ref().is_none_or(|p| !p.is_file()) {
        let found = ai.join(cs_pipeline::components::MODEL_FILE);
        if found.is_file() {
            cfg.ai.model_path = Some(found);
        }
    }
}

/// Whether both AI components exist. AI scanning defaults to on, but the switch is
/// only meaningful when the runtime library and model weights are actually present.
#[must_use]
pub fn ai_components_ready(cfg: &Config) -> bool {
    let runtime = cfg.ai.runtime_path.as_ref().is_some_and(|p| p.is_file())
        || cs_pipeline::components::installed(cs_pipeline::components::ComponentKind::OnnxRuntime);
    let model = cfg.ai.model_path.as_ref().is_some_and(|p| p.is_file())
        || cs_pipeline::components::installed(cs_pipeline::components::ComponentKind::Model);
    runtime && model
}

/// Puts every setting back to its documented default, keeping the component paths.
///
/// The paths are not preferences: `media.ffmpeg_path = C:\ffmpeg\bin\ffmpeg.exe` says
/// where the binary is, and wiping it on a reset would silently disable scanning for a
/// user who had pointed the tool at a build outside the data directory. So the four
/// component paths survive the reset and everything else comes from `Config::default()`.
/// A path that no longer points at a file is not a preference, so it is dropped and
/// `adopt_downloaded` gets a chance to find the component in the data directory.
pub fn reset_to_defaults(cfg: &mut Config) {
    let alive = |p: &Option<PathBuf>| p.as_ref().filter(|p| p.is_file()).cloned();
    let kept = (
        alive(&cfg.media.ffmpeg_path),
        alive(&cfg.media.ffprobe_path),
        alive(&cfg.ai.runtime_path),
        alive(&cfg.ai.model_path),
    );
    *cfg = Config::default();
    cfg.media.ffmpeg_path = kept.0;
    cfg.media.ffprobe_path = kept.1;
    cfg.ai.runtime_path = kept.2;
    cfg.ai.model_path = kept.3;
    adopt_downloaded(cfg);
    if cfg.ai.enabled && !ai_components_ready(cfg) {
        cfg.ai.enabled = false;
    }
}

/// Writes the configuration back to the resolved path.
pub fn save(cfg: &Config) -> Result<(), String> {
    let Some(path) = path() else {
        return Err("无法确定配置文件位置".to_string());
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建 {}: {e}", parent.display()))?;
        }
    }
    let text = cfg.to_toml().map_err(|e| e.to_string())?;
    // A truncated configuration file is worse than a stale one: the next launch would
    // fail to parse it, fall back to the defaults and write those back, silently losing
    // every setting the user made. The temporary file plus rename keeps the old file
    // intact until the new one is complete.
    cs_core::fsx::write_replacing(&path, text.as_bytes())
        .map_err(|e| format!("无法写入 {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resolved_path_is_a_file_named_after_the_constant() {
        // The crate forbids unsafe code, so the environment variable is not set here;
        // what is worth asserting is that the fallback names the file the settings page
        // writes. A test binary always has an executable directory.
        let resolved = path();
        assert!(
            resolved.is_some(),
            "an executable directory is always known"
        );
        assert!(resolved.unwrap().ends_with(FILE_NAME));
    }

    #[test]
    fn a_reset_restores_defaults_but_keeps_live_component_paths() {
        // Losing the ffmpeg path on a reset would disable scanning until the user found
        // the build again, which is not what "restore defaults" means for a path. Dummy
        // files stand in for the binaries so the test does not depend on ffmpeg being
        // installed on the machine running it.
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = dir.path().join("ffmpeg.exe");
        let model = dir.path().join("dinov2.onnx");
        let runtime = dir.path().join("runtime.dll");
        std::fs::write(&ffmpeg, b"").unwrap();
        std::fs::write(&model, b"").unwrap();
        std::fs::write(&runtime, b"").unwrap();
        let mut cfg = Config::default();
        cfg.audio.min_share = 0.71;
        cfg.visual.sample_count = 3;
        cfg.ai.enabled = false;
        cfg.media.ffmpeg_path = Some(ffmpeg.clone());
        cfg.ai.model_path = Some(model.clone());
        cfg.ai.runtime_path = Some(runtime.clone());
        reset_to_defaults(&mut cfg);
        let defaults = Config::default();
        assert_eq!(cfg.audio.min_share, defaults.audio.min_share);
        assert_eq!(cfg.visual.sample_count, defaults.visual.sample_count);
        assert!(
            cfg.ai.enabled,
            "reset restores the default: AI scanning on when components are present"
        );
        assert_eq!(cfg.media.ffmpeg_path.as_deref(), Some(ffmpeg.as_path()));
        assert_eq!(cfg.ai.model_path.as_deref(), Some(model.as_path()));
    }

    #[test]
    fn a_reset_drops_a_path_that_no_longer_exists() {
        let mut cfg = Config::default();
        cfg.media.ffmpeg_path = Some(PathBuf::from("C:\\gone\\ffmpeg.exe"));
        reset_to_defaults(&mut cfg);
        assert!(
            cfg.media.ffmpeg_path.as_ref().is_none_or(|p| p.is_file()),
            "a stale path is replaced or cleared, never kept"
        );
    }

    #[test]
    fn an_unreadable_file_is_copied_before_defaults_take_over() {
        // The settings page rewrites the configuration on every edit, so a file that fails
        // to parse would be replaced by defaults on the first change. Keeping a copy is what
        // lets the user repair their own values.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        std::fs::write(&file, "this is not toml {{{}").unwrap();
        let err = Config::load_or_create(&file).expect_err("parse fails");
        let backup = file.with_extension("toml.broken");
        assert!(
            std::fs::copy(&file, &backup).is_ok(),
            "the original bytes must be copyable: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "this is not toml {{{}"
        );
    }

    #[test]
    fn a_round_trip_through_disk_preserves_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let mut cfg = Config::default();
        cfg.audio.min_share = 0.55;
        let text = cfg.to_toml().unwrap();
        std::fs::write(&file, text).unwrap();
        let back = Config::load_or_create(&file).unwrap();
        assert_eq!(back, cfg);
    }
}
