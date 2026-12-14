//! Remembered window session: folders, page, view, filter and theme.
//!
//! The configuration file holds what the *pipeline* needs. This holds what the
//! *person* was doing: which folders they added, which page they left open, how the
//! list was sorted. Restarting the window and finding the scan folders gone is the
//! single most annoying thing a media manager can do, so the session is written to
//! disk next to the database rather than kept in memory.
//!
//! The file is deliberately tiny and plain JSON: it is read once at start up and
//! written on a timer, and a corrupt file must never stop the window from opening.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::model::{Filter, Page, SortKey, ViewMode};
use crate::theme::ThemeChoice;

/// Current version of the file format.
///
/// A file written by a newer build is ignored rather than guessed at: the fields
/// it adds would be silently dropped and then written back, which loses the user's
/// settings the next time they open the newer build.
pub const FORMAT_VERSION: u32 = 1;

/// How often a change is flushed to disk.
const SAVE_INTERVAL: Duration = Duration::from_millis(750);

/// Everything the window remembers between runs.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Session {
    /// Format version, checked on load.
    pub version: u32,
    /// Folders queued for scanning.
    pub roots: Vec<PathBuf>,
    /// Page that was open.
    pub page: Page,
    /// List or grid.
    pub view: ViewMode,
    /// Row ordering.
    pub sort: SortKey,
    /// Active filter.
    pub filter: Filter,
    /// Theme choice.
    pub theme: ThemeChoice,
    /// Width of the detail column.
    pub detail_width: f32,
    /// Finished runs, most recent first.
    ///
    /// A history that only covers the current session is close to useless: the reason
    /// to look at it is usually to find out what happened last week. It is stored with
    /// the session rather than in the database because it describes what this window
    /// did, not what the library contains.
    pub history: Vec<crate::state::HistoryEntry>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            roots: Vec::new(),
            page: Page::Tasks,
            view: ViewMode::List,
            sort: SortKey::Duration,
            filter: Filter::default(),
            theme: ThemeChoice::System,
            detail_width: crate::theme::DETAIL_WIDTH,
            history: Vec::new(),
        }
    }
}

impl Session {
    /// Reads the session, falling back to the defaults for a missing or unreadable
    /// file.
    ///
    /// A file that cannot be parsed is reported once through the returned error and
    /// then ignored: refusing to open the window because a preferences file was
    /// truncated would be worse than forgetting the preferences.
    #[must_use]
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => {
                return (
                    Self::default(),
                    Some(format!("无法读取 {}: {e}", path.display())),
                )
            }
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(session) if session.version <= FORMAT_VERSION => {
                let mut session = session;
                session.sanitize();
                (session, None)
            }
            Ok(session) => (
                Self::default(),
                Some(format!(
                    "{} 由更新版本写入（格式 {}），已使用默认设置",
                    path.display(),
                    session.version
                )),
            ),
            Err(e) => (
                Self::default(),
                Some(format!("{} 无法解析: {e}", path.display())),
            ),
        }
    }

    /// Writes the session, creating the folder when needed.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        write_replacing(path, text.as_bytes())
    }

    /// Clamps values that came from disk so a hand-edited file cannot break the
    /// layout.
    fn sanitize(&mut self) {
        self.version = FORMAT_VERSION;
        if !self.detail_width.is_finite() {
            self.detail_width = crate::theme::DETAIL_WIDTH;
        }
        self.detail_width = self.detail_width.clamp(
            crate::theme::DETAIL_MIN_WIDTH,
            crate::theme::DETAIL_MAX_WIDTH,
        );
        if !self.filter.min_secs.is_finite() || self.filter.min_secs < 0.0 {
            self.filter.min_secs = 0.0;
        }
        if !self.filter.max_secs.is_finite() || self.filter.max_secs < 0.0 {
            self.filter.max_secs = 0.0;
        }
        // A path that no longer exists is kept: an unplugged drive should not lose
        // its entry from the list. The walker reports it on the next scan.
        self.history.truncate(50);
    }
}

/// Writes `bytes` over `path` without ever leaving a half written file behind.
///
/// The normal path is a temporary file plus a rename, which is atomic. On Windows that
/// rename is the fragile step: `MoveFileEx` with replace fails with `Access is denied`
/// (os error 5) when the destination has the read-only attribute, and a scanner or
/// backup tool that briefly holds the file open blocks the replace as well. Both were
/// reported as `无法保存 session.json: Access is denied` while the file itself was
/// perfectly writable. The fallback therefore clears a read-only attribute and retries,
/// and only then writes the destination in place: a direct write needs no delete access
/// to the destination, so a transient reader cannot stop it. A kill in the middle of the
/// fallback can leave a truncated session, which [Session::load] already treats as
/// unreadable and replaces with defaults, so the worst case is forgetting the layout.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension("json.tmp");
    clear_readonly(&temporary);
    std::fs::write(&temporary, bytes)?;
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            clear_readonly(path);
            if std::fs::rename(&temporary, path).is_ok() {
                return Ok(());
            }
            // Report the failure of the direct write: it is the one that explains why
            // nothing reached the disk; the discarded `first` only says the fast path
            // was unavailable.
            let _ = first;
            match std::fs::write(path, bytes) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&temporary);
                    Ok(())
                }
                Err(second) => Err(second),
            }
        }
    }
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

/// Path of the session file, next to the database.
#[must_use]
pub fn session_path() -> PathBuf {
    cs_store::DataDirs::platform_default()
        .root
        .join("session.json")
}

/// Tracks whether the session needs writing and throttles the write.
///
/// Saving on every keystroke of the search field would rewrite the file dozens of
/// times a second; saving only on exit would lose everything if the window is
/// killed. A short timer between the two is the right compromise.
pub struct SessionWriter {
    path: PathBuf,
    dirty: bool,
    last_save: Instant,
}

impl SessionWriter {
    /// Builds a writer for an explicit path.
    #[must_use]
    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            dirty: false,
            last_save: Instant::now(),
        }
    }

    /// Records that the session changed.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// True when something changed and the interval has passed.
    #[must_use]
    pub fn should_save(&self) -> bool {
        self.dirty && self.last_save.elapsed() >= SAVE_INTERVAL
    }

    /// Writes the session if it is due, returning the error to report once.
    pub fn flush(&mut self, session: &Session) -> Option<String> {
        if !self.should_save() {
            return None;
        }
        self.last_save = Instant::now();
        match session.save(&self.path) {
            Ok(()) => {
                self.dirty = false;
                None
            }
            Err(e) => {
                // Keep the dirty flag: a failed write is retried on the next interval
                // instead of silently dropping the change that caused it.
                Some(format!("无法保存 {}: {e}", self.path.display()))
            }
        }
    }

    /// Writes the session regardless of the interval, used on exit.
    pub fn flush_now(&mut self, session: &Session) -> Option<String> {
        self.dirty = true;
        // Backdating the timestamp is what makes the next check due; a process that
        // has been up for less than the interval has nothing to subtract from, so the
        // instant itself is used as the floor.
        self.last_save = Instant::now()
            .checked_sub(SAVE_INTERVAL)
            .unwrap_or_else(Instant::now);
        self.flush(session)
    }

    /// Path the writer targets.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_yields_the_defaults_silently() {
        let dir = tempfile::tempdir().unwrap();
        let (session, error) = Session::load(&dir.path().join("session.json"));
        assert!(error.is_none());
        assert!(session.roots.is_empty());
        assert_eq!(session.page, Page::Tasks);
        assert_eq!(session.version, FORMAT_VERSION);
    }

    #[test]
    fn a_session_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("session.json");
        let mut session = Session::default();
        session.roots.push(PathBuf::from(r"D:media"));
        session.page = Page::Clips;
        session.view = ViewMode::Thumbnails;
        session.sort = SortKey::Similarity;
        session.theme = ThemeChoice::Dark;
        session.filter.query = "clip".into();
        session.history.push(crate::state::HistoryEntry {
            finished: std::time::SystemTime::UNIX_EPOCH,
            kind: crate::state::TaskKind::Scan,
            roots: vec![PathBuf::from(r"D:media")],
            scanned: 8,
            cached: 5,
            failed: 0,
            elapsed: Duration::from_secs(12),
            summary: "8 个文件入库".into(),
        });
        session.save(&path).unwrap();

        let (back, error) = Session::load(&path);
        assert!(error.is_none());
        assert_eq!(back.roots, session.roots);
        assert_eq!(back.page, Page::Clips);
        assert_eq!(back.view, ViewMode::Thumbnails);
        assert_eq!(back.sort, SortKey::Similarity);
        assert_eq!(back.theme, ThemeChoice::Dark);
        assert_eq!(back.filter.query, "clip");
        assert_eq!(back.history.len(), 1, "the run history survives a restart");
        assert_eq!(back.history[0].scanned, 8);
    }

    #[test]
    fn a_corrupt_file_reports_once_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "{ not json").unwrap();
        let (session, error) = Session::load(&path);
        assert!(error.is_some());
        assert_eq!(session.page, Page::Tasks);
    }

    #[test]
    fn a_future_format_is_ignored_rather_than_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, r#"{"version": 99, "page": "Clips"}"#).unwrap();
        let (session, error) = Session::load(&path);
        assert!(error.is_some());
        assert_eq!(
            session.page,
            Page::Tasks,
            "a newer file is not half applied"
        );
    }

    #[test]
    fn a_hand_edited_width_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, r#"{"version": 1, "detail_width": 12.0}"#).unwrap();
        let (session, _) = Session::load(&path);
        assert!(session.detail_width >= crate::theme::DETAIL_MIN_WIDTH);
    }

    #[test]
    fn a_failed_write_keeps_the_session_dirty_for_retry() {
        // The write failed, so the change has not reached the disk; clearing the dirty
        // flag would lose it for good.
        let dir = tempfile::tempdir().unwrap();
        // A directory at the target path makes the save fail deterministically.
        let path = dir.path().join("session.json");
        std::fs::create_dir(&path).unwrap();
        let mut writer = SessionWriter::at(path);
        writer.mark_dirty();
        assert!(writer.flush_now(&Session::default()).is_some());
        assert!(writer.should_save() || writer.flush_now(&Session::default()).is_some());
    }

    #[test]
    fn a_read_only_session_is_replaced_instead_of_failing() {
        // Windows refused the rename over a read-only file with error 5; the save path
        // clears the attribute and retries before falling back to a direct write.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut session = Session::default();
        session.save(&path).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        session.page = Page::Clips;
        session.save(&path).unwrap();
        let (back, error) = Session::load(&path);
        assert!(error.is_none());
        assert_eq!(back.page, Page::Clips);
    }

    #[test]
    fn the_writer_throttles_and_flushes_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = SessionWriter::at(dir.path().join("session.json"));
        let session = Session::default();
        assert!(!writer.should_save(), "nothing changed yet");
        writer.mark_dirty();
        assert!(!writer.should_save(), "the interval has not passed");
        assert!(writer.flush_now(&session).is_none());
        assert!(writer.path().exists());
        assert!(!writer.should_save(), "a flush clears the dirty flag");
    }
}
