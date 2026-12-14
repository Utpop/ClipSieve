//! Small filesystem helpers shared by the front ends.
//!
//! The only thing here is a replace that survives Windows: a plain `std::fs::write`
//! truncates the destination first, so a crash or a power loss in between leaves a
//! half written file, and a preferences file that no longer parses is worse than no
//! preferences file at all. A temporary file plus a rename is atomic, and the
//! fallback covers the cases where the rename itself is refused.

use std::path::Path;

/// Suffix of the temporary file written before the rename.
const TEMP_SUFFIX: &str = ".tmp";

/// Writes `bytes` over `path` without ever leaving a half written file behind.
///
/// The normal path is a temporary file plus a rename, which is atomic. On Windows that
/// rename is the fragile step: `MoveFileEx` with replace fails with `Access is denied`
/// (os error 5) when the destination has the read-only attribute, and a scanner or
/// backup tool that briefly holds the file open blocks the replace as well. The
/// fallback therefore clears a read-only attribute and retries, and only then writes
/// the destination in place: a direct write needs no delete access to the destination,
/// so a transient reader cannot stop it. A kill during the fallback can leave a
/// truncated file, which every caller already treats as unreadable and replaces with
/// defaults.
///
/// # Errors
///
/// Returns the error of the direct write: it is the one that explains why nothing
/// reached the disk, while the discarded rename error only says the fast path was
/// unavailable.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = temporary_path(path);
    clear_readonly(&temporary);
    std::fs::write(&temporary, bytes)?;
    if std::fs::rename(&temporary, path).is_ok() {
        return Ok(());
    }
    clear_readonly(path);
    if std::fs::rename(&temporary, path).is_ok() {
        return Ok(());
    }
    std::fs::write(path, bytes)?;
    let _ = std::fs::remove_file(&temporary);
    Ok(())
}

/// Builds the temporary path used during a replace.
fn temporary_path(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(TEMP_SUFFIX);
    std::path::PathBuf::from(name)
}

/// Removes the read-only attribute if it is set.
///
/// A missing file is not an error here: the caller either just created it or is about
/// to. Only Windows sets this attribute in normal use; on other platforms the call is
/// harmless.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) {
    #[cfg(windows)]
    if let Ok(meta) = std::fs::metadata(path) {
        let mut permissions = meta.permissions();
        if permissions.readonly() {
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
    // On Unix the read-only bit is a permission mode: chmod-ing it away would widen
    // access to other users, and a file owned by the user is writable already.
    #[cfg(not(windows))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_is_created_with_the_exact_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        write_replacing(&path, b"hello").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        assert!(
            !temporary_path(&path).exists(),
            "the temporary file must not survive"
        );
    }

    #[test]
    fn an_existing_file_is_replaced_not_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"a much longer line").unwrap();
        write_replacing(&path, b"short").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
    }

    #[test]
    fn a_read_only_destination_is_replaced_instead_of_failing() {
        // Windows refused the rename over a read-only file with error 5; the helper
        // clears the attribute and retries before falling back to a direct write.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"old").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        write_replacing(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn a_missing_parent_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("absent").join("a.txt");
        assert!(write_replacing(&path, b"x").is_err());
    }
}
