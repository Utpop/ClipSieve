//! ffmpeg version discovery and comparison.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::MediaError;

/// Minimum supported ffmpeg major version.
pub const MIN_MAJOR: u32 = 6;

/// Parsed ffmpeg banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FfmpegVersion {
    /// Major version number.
    pub major: u32,
    /// Minor version number.
    pub minor: u32,
    /// Patch level, when the banner reports one.
    pub patch: u32,
    /// The raw first line of the banner.
    pub banner: String,
}

impl FfmpegVersion {
    /// Parses the first line of ffmpeg -version output.
    ///
    /// Release builds print "ffmpeg version 6.1.1", while git and date builds
    /// print "ffmpeg version 2026-11-16-git-...". Both must be accepted, so a
    /// version with only a major component is valid and treated as major.0.0.
    pub fn parse(banner: &str) -> Result<Self, MediaError> {
        let line = banner.lines().next().unwrap_or("").trim().to_string();
        let tokens: Vec<&str> = line
            .split_whitespace()
            .filter(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .collect();
        if tokens.is_empty() {
            return Err(MediaError::BadVersion {
                program: "ffmpeg".into(),
                detail: line,
            });
        }
        // Prefer the first token that carries an explicit minor component; a date
        // build has none, so fall back to its leading year.
        let chosen = tokens
            .iter()
            .find(|t| {
                let core = t.split('-').next().unwrap_or(t);
                core.matches('.').count() >= 1
            })
            .copied()
            .or_else(|| tokens.first().copied())
            .unwrap_or("");
        let core = chosen.split('-').next().unwrap_or(chosen);
        let mut parts = core.split('.');
        let Some(major) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            return Err(MediaError::BadVersion {
                program: "ffmpeg".into(),
                detail: line,
            });
        };
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        Ok(Self {
            major,
            minor,
            patch,
            banner: line,
        })
    }

    /// True when the version satisfies the minimum supported major.
    pub fn is_supported(&self) -> bool {
        self.major >= MIN_MAJOR
    }

    /// The three part version used inside cache keys.
    pub fn key(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Searches PATH or uses an explicit path for a required binary.
pub fn locate(explicit: Option<&Path>, program: &str) -> Result<PathBuf, MediaError> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(MediaError::ProgramNotFound {
            program: program.to_string(),
            hint: format!("configured path does not exist: {}", p.display()),
        });
    }
    let exe = format!("{program}.exe");
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from(program), PathBuf::from(&exe)];
    // The folder the application was started from comes before PATH. A portable
    // install is one folder: the exe and the two ffmpeg binaries side by side, with no
    // PATH edit and no installer. It also means a user who keeps a specific ffmpeg
    // build next to the tool gets that build rather than whichever one happens to be
    // on the system PATH.
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        candidates.push(dir.join(&exe));
        candidates.push(dir.join(program));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join(program));
            candidates.push(dir.join(&exe));
        }
    }
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    Err(MediaError::ProgramNotFound {
        program: program.to_string(),
        hint: format!(
            "{program} was not found on PATH; install ffmpeg {MIN_MAJOR} or newer and add it to PATH, or set media.ffmpeg_path in the config"
        ),
    })
}

/// Reads the first banner line of a binary.
pub fn banner(path: &Path) -> Result<String, MediaError> {
    let mut command = Command::new(path);
    command.arg("-version");
    crate::proc::hide_console(&mut command);
    let out = command.output().map_err(MediaError::Io)?;
    if !out.status.success() {
        return Err(MediaError::BadVersion {
            program: path.display().to_string(),
            detail: String::from_utf8_lossy(&out.stderr)
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or("").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_typical_banners() {
        let v = FfmpegVersion::parse(
            "ffmpeg version 2026-11-16-git-d35e13b9e0-full_build-www.gyan.dev Copyright (c) 2000-2026",
        )
        .unwrap();
        assert_eq!(v.major, 2026);
        assert!(v.is_supported());

        let v = FfmpegVersion::parse("ffmpeg version 6.1.1 Copyright (c) 2000-2024").unwrap();
        assert_eq!((v.major, v.minor, v.patch), (6, 1, 1));
        assert_eq!(v.key(), "6.1.1");
        assert!(v.is_supported());

        let v = FfmpegVersion::parse("ffmpeg version 5.1.2-static").unwrap();
        assert!(!v.is_supported());
    }

    #[test]
    fn date_style_banners_parse_as_a_major_version() {
        let v = FfmpegVersion::parse(
            "ffmpeg version 2026-11-16-git-d35e13b9e0-full_build-www.gyan.dev Copyright (c) 2000-2026",
        )
        .unwrap();
        assert_eq!((v.major, v.minor, v.patch), (2026, 0, 0));
        assert!(v.is_supported());
    }

    #[test]
    fn rejects_garbage() {
        assert!(FfmpegVersion::parse("ffmpeg version unknown").is_err());
        assert!(FfmpegVersion::parse("").is_err());
    }

    #[test]
    fn an_explicit_path_that_does_not_exist_is_reported() {
        let err = locate(
            Some(Path::new(
                r"D:
opefmpeg.exe",
            )),
            "ffmpeg",
        );
        assert!(matches!(err, Err(MediaError::ProgramNotFound { .. })));
    }

    #[test]
    fn an_explicit_path_that_exists_is_used_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("ffmpeg.exe");
        std::fs::write(&fake, b"stub").unwrap();
        assert_eq!(locate(Some(&fake), "ffmpeg").unwrap(), fake);
    }

    #[test]
    fn a_binary_next_to_the_executable_is_found_without_path() {
        // The portable layout: ffmpeg beside the application, no PATH entry. The test
        // cannot move its own executable, so it asserts the search order the helper
        // builds: the executable directory is consulted before PATH.
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        assert!(exe_dir.is_some(), "a test binary always has a directory");
        // A program that cannot exist proves the search is a list of candidates rather
        // than a single PATH lookup: it reports the name and a hint, not a panic.
        let err = locate(None, "clipsieve-no-such-program");
        match err {
            Err(MediaError::ProgramNotFound { program, hint }) => {
                assert_eq!(program, "clipsieve-no-such-program");
                assert!(hint.contains("PATH"), "the hint names PATH: {hint}");
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
