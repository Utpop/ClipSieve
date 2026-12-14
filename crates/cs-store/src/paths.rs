//! Placement of the database, the model cache and the thumbnail cache.
//!
//! Everything lives under one data directory so that a portable install is a
//! single folder, and a per-drive mode puts the database next to the media so a
//! removable disk carries its own cache.

use std::path::{Path, PathBuf};

/// Directory layout of the application data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDirs {
    /// Root of the data directory.
    pub root: PathBuf,
}

impl DataDirs {
    /// Builds the layout for an explicit root.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves the platform default data directory.
    ///
    /// Windows uses LOCALAPPDATA, macOS uses Application Support, Linux follows
    /// the XDG base directory specification.
    #[must_use]
    pub fn platform_default() -> Self {
        if let Some(dir) = std::env::var_os("CLIPSIEVE_DATA_DIR") {
            return Self::at(PathBuf::from(dir));
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(base) = std::env::var_os("LOCALAPPDATA") {
                return Self::at(PathBuf::from(base).join("ClipSieve"));
            }
            if let Some(profile) = std::env::var_os("USERPROFILE") {
                return Self::at(
                    PathBuf::from(profile)
                        .join("AppData")
                        .join("Local")
                        .join("ClipSieve"),
                );
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(home) = std::env::var_os("HOME") {
                return Self::at(
                    PathBuf::from(home)
                        .join("Library")
                        .join("Application Support")
                        .join("ClipSieve"),
                );
            }
        }
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return Self::at(PathBuf::from(xdg).join("clipsieve"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Self::at(
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("clipsieve"),
            );
        }
        Self::at(PathBuf::from(".clipsieve"))
    }

    /// Path of the SQLite database.
    #[must_use]
    pub fn db_path(&self) -> PathBuf {
        self.root.join("clipsieve.db")
    }

    /// Directory holding the ONNX model and runtime library.
    #[must_use]
    pub fn ai_dir(&self) -> PathBuf {
        self.root.join("ai")
    }

    /// Directory holding generated thumbnails.
    #[must_use]
    pub fn thumbnails_dir(&self) -> PathBuf {
        self.root.join("thumbnails")
    }

    /// Directory holding log files.
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Creates every directory, returning the database path.
    pub fn ensure(&self) -> Result<PathBuf, std::io::Error> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::create_dir_all(self.ai_dir())?;
        std::fs::create_dir_all(self.thumbnails_dir())?;
        std::fs::create_dir_all(self.logs_dir())?;
        Ok(self.db_path())
    }
}

/// Returns the per-drive database path for a media root.
///
/// The database sits in a hidden folder at the root of the drive that holds the
/// media, so that unplugging the disk does not orphan the cache.
#[must_use]
pub fn per_drive_db(media_root: &Path) -> PathBuf {
    drive_root(media_root)
        .join(".clipsieve")
        .join("clipsieve.db")
}

fn drive_root(path: &Path) -> PathBuf {
    let mut root = PathBuf::new();
    for component in path.components() {
        root.push(component);
        if matches!(component, std::path::Component::RootDir) {
            break;
        }
    }
    if root.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_paths_are_under_the_root() {
        let dirs = DataDirs::at("cache");
        assert_eq!(dirs.db_path(), Path::new("cache").join("clipsieve.db"));
        assert!(dirs.ai_dir().starts_with("cache"));
        assert!(dirs.thumbnails_dir().starts_with("cache"));
        assert!(dirs.logs_dir().starts_with("cache"));
    }

    #[test]
    fn platform_default_is_absolute_or_relative_to_cwd() {
        let dirs = DataDirs::platform_default();
        assert!(!dirs.root.as_os_str().is_empty());
    }

    #[test]
    fn per_drive_path_lands_on_the_drive_root() {
        let p = per_drive_db(Path::new(r"D:\media\videos\2024"));
        assert!(p.starts_with(r"D:\"));
        assert!(p.to_string_lossy().contains(".clipsieve"));
    }
}
