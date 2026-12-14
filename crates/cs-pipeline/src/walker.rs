//! Folder walking with extension filtering.
//!
//! The walker is deliberately dependency free: it only needs to enumerate media
//! files, skip hidden entries and honour a small ignore list, which is not enough
//! to justify another crate.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use cs_core::CancelToken;

/// Extensions considered video containers.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "webm", "mpg", "mpeg", "m2ts", "ts", "mts",
    "vob", "3gp", "ogv", "rmvb", "rm", "asf", "divx", "f4v", "mxf",
];

/// Folder names that never contain user media.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "$RECYCLE.BIN",
    "System Volume Information",
];

/// Options controlling a walk.
#[derive(Clone, Debug)]
pub struct WalkOptions {
    /// Folders to start from.
    pub roots: Vec<PathBuf>,
    /// Lower case extensions to accept.
    pub extensions: HashSet<String>,
    /// Follow symbolic links and junctions.
    pub follow_links: bool,
    /// Files smaller than this are skipped, in bytes.
    pub min_size: u64,
}

impl Default for WalkOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            extensions: VIDEO_EXTENSIONS.iter().map(|s| (*s).to_string()).collect(),
            follow_links: false,
            min_size: 4096,
        }
    }
}

impl WalkOptions {
    /// Builds options for a set of roots with the default extension list.
    #[must_use]
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            ..Self::default()
        }
    }
}

/// A media file found by the walker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkedFile {
    /// Absolute path.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
}

/// Walks every root and returns the media files it found.
///
/// Errors on individual entries are reported through the callback and do not
/// abort the walk: one unreadable folder should not lose the rest of a library.
pub fn walk(
    opts: &WalkOptions,
    cancel: &CancelToken,
    mut on_error: impl FnMut(&Path, &std::io::Error),
) -> Vec<WalkedFile> {
    let mut out = Vec::new();
    // Files are deduplicated by their absolute path: canonicalising every entry costs
    // one syscall per file, which on a hundred thousand file library is a measurable
    // share of the walk. Only followed links are canonicalised, because those are the
    // ones that can alias a path that was already seen.
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    if opts.follow_links {
        for root in &opts.roots {
            if let Ok(canonical) = root.canonicalize() {
                visited.insert(canonical);
            }
        }
    }
    for root in &opts.roots {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if cancel.is_cancelled() {
                return out;
            }
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) => {
                    on_error(&dir, &e);
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        on_error(&dir, &e);
                        continue;
                    }
                };
                let path = entry.path();
                // `DirEntry::metadata` reports the link itself, so a symbolic link or a
                // Windows junction to a folder looked like neither a file nor a
                // directory and was silently dropped even with `follow_links` set. The
                // follow flag decides whether the target's metadata is used.
                let meta = match entry.metadata() {
                    Ok(m) if !m.is_symlink() => m,
                    Ok(_link) => {
                        if !opts.follow_links {
                            continue;
                        }
                        match std::fs::metadata(&path) {
                            Ok(target) => target,
                            Err(e) => {
                                on_error(&path, &e);
                                continue;
                            }
                        }
                    }
                    Err(e) => {
                        on_error(&path, &e);
                        continue;
                    }
                };
                if meta.is_dir() {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if name.starts_with('.') || IGNORED_DIRS.contains(&name) {
                        continue;
                    }
                    // A followed link can point back up the tree; canonicalising the
                    // directory once is what stops the walk from looping forever.
                    if opts.follow_links {
                        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                        if !visited.insert(canonical) {
                            continue;
                        }
                    }
                    stack.push(path);
                    continue;
                }
                if !meta.is_file() || meta.len() < opts.min_size {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if !opts.extensions.contains(&ext) {
                    continue;
                }
                let key = if opts.follow_links {
                    path.canonicalize().unwrap_or_else(|_| path.clone())
                } else {
                    path.clone()
                };
                if !seen.insert(key) {
                    continue;
                }
                out.push(WalkedFile {
                    path,
                    size: meta.len(),
                    mtime_ns: mtime_of(&meta),
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Returns the modification time in nanoseconds since the Unix epoch.
#[must_use]
pub fn mtime_ns(path: &Path) -> i64 {
    std::fs::metadata(path).map_or(0, |m| mtime_of(&m))
}

/// Modification time of metadata that was already read.
///
/// The walker holds the metadata of every entry it accepts, so reading the
/// timestamp from it avoids a second stat call per file. On a library of a hundred
/// thousand files that second call is a measurable share of the walk.
#[must_use]
pub fn mtime_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_extensions_cover_common_containers() {
        let opts = WalkOptions::default();
        for ext in ["mp4", "mkv", "mov", "ts", "rmvb"] {
            assert!(opts.extensions.contains(ext), "{ext} should be accepted");
        }
        assert!(!opts.extensions.contains("jpg"));
        assert_eq!(opts.min_size, 4096);
        assert!(!opts.follow_links);
    }

    #[test]
    fn walk_finds_media_and_skips_others() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.mp4"), vec![0u8; 8192]).unwrap();
        std::fs::write(root.join("b.txt"), vec![0u8; 8192]).unwrap();
        std::fs::write(root.join("c.MKV"), vec![0u8; 8192]).unwrap();
        std::fs::write(root.join("tiny.mp4"), vec![0u8; 8]).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join(".hidden").join("d.mp4"), vec![0u8; 8192]).unwrap();

        let opts = WalkOptions::new(vec![root.to_path_buf()]);
        let found = walk(&opts, &CancelToken::new(), |_, _| {});
        let names: Vec<String> = found
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.mp4", "c.MKV"]);
    }

    #[test]
    fn a_followed_link_to_a_folder_is_walked() {
        // A junction or symbolic link reports the link itself from DirEntry::metadata,
        // so an earlier version dropped linked folders entirely and the follow flag had
        // no effect at all.
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("library");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("a.mp4"), vec![0u8; 8192]).unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let link = root.join("linked");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        if !linked {
            // Creating a link needs a privilege on Windows; the assertion is skipped
            // rather than failed because the behaviour under test is the walker's.
            return;
        }
        let plain = walk(
            &WalkOptions::new(vec![root.clone()]),
            &CancelToken::new(),
            |_, _| {},
        );
        assert!(
            plain.is_empty(),
            "a link must be skipped unless asked to follow"
        );
        let opts = WalkOptions {
            follow_links: true,
            ..WalkOptions::new(vec![root])
        };
        let found = walk(&opts, &CancelToken::new(), |_, _| {});
        assert_eq!(found.len(), 1, "the linked folder must be walked");
        assert!(found[0].path.ends_with("a.mp4"));
    }

    #[test]
    fn walk_descends_into_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("season 1");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("e01.mp4"), vec![0u8; 8192]).unwrap();
        let opts = WalkOptions::new(vec![dir.path().to_path_buf()]);
        let found = walk(&opts, &CancelToken::new(), |_, _| {});
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("e01.mp4"));
    }

    #[test]
    fn cancellation_stops_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.mp4"), vec![0u8; 8192]).unwrap();
        let token = CancelToken::new();
        token.cancel();
        let found = walk(
            &WalkOptions::new(vec![dir.path().to_path_buf()]),
            &token,
            |_, _| {},
        );
        assert!(found.is_empty());
    }

    #[test]
    fn missing_root_reports_an_error_and_returns_empty() {
        let opts = WalkOptions::new(vec![PathBuf::from("definitely-not-here-42")]);
        let mut errors = 0;
        let found = walk(&opts, &CancelToken::new(), |_, _| errors += 1);
        assert!(found.is_empty());
        assert_eq!(errors, 1);
    }

    #[test]
    fn mtime_is_positive_for_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.mp4");
        std::fs::write(&p, b"x").unwrap();
        assert!(mtime_ns(&p) > 0);
        assert_eq!(mtime_ns(Path::new("nope-42")), 0);
    }
}
