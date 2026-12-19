//! Typed read and write helpers over the schema.
//!
//! Every writer takes a batch so the caller controls transaction boundaries; the
//! pipeline commits once per file, which keeps a crash from losing more than the
//! file in flight.

use std::path::{Path, PathBuf};

use cs_core::fingerprint::{AudioFingerprint, Border, DenseVisualSample, VisualSample};
use cs_core::types::{AudioWord, FileId, PdqHash, QuantEmbedding};
use cs_core::{Group, GroupMember, MemberRole, PairMatch, RelationKind, Side, TimeRange};
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::StoreError;

/// Lifecycle state of one scanned file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    /// Fingerprints are complete.
    Ok,
    /// Decoded, but the container has no audio track.
    NoAudio,
    /// Decoding failed; the row is kept so the file is not retried every run.
    DecodeFailed,
    /// The file disappeared between the walk and the scan.
    Missing,
}

impl FileStatus {
    /// Stable name used in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoAudio => "no_audio",
            Self::DecodeFailed => "decode_failed",
            Self::Missing => "missing",
        }
    }

    /// Parses the stored name.
    #[must_use]
    pub fn from_str_exact(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "no_audio" => Some(Self::NoAudio),
            "decode_failed" => Some(Self::DecodeFailed),
            "missing" => Some(Self::Missing),
            _ => None,
        }
    }
}

/// A row of the files table with its metadata filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRow {
    /// Database identity.
    pub id: FileId,
    /// Absolute path.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    /// Duration in milliseconds, when known.
    pub duration_ms: Option<u64>,
    /// Width in pixels.
    pub width: Option<u32>,
    /// Height in pixels.
    pub height: Option<u32>,
    /// Frame rate.
    pub fps: Option<f64>,
    /// Codec name.
    pub codec: Option<String>,
    /// Bitrate in bit/s.
    pub bitrate: Option<u64>,
    /// Lifecycle state.
    pub status: FileStatus,
    /// Audio fingerprint state name.
    pub audio_state: Option<String>,
    /// Fingerprint key the row was produced with.
    pub fingerprint_key: Option<String>,
    /// Unix seconds of the last successful fingerprint.
    pub indexed_at: Option<i64>,
}

/// Inserts or updates a file row and returns its identity.
pub fn upsert_file(conn: &Connection, row: &FileRow) -> Result<FileId, StoreError> {
    let path = row.path.to_string_lossy().to_string();
    // RETURNING gives the id back from the same statement: the old form ran a second
    // query per file, which on a library of a hundred thousand files is a hundred
    // thousand extra round trips inside the write loop.
    let id: i64 = conn.query_row(
        "INSERT INTO files (path, size, mtime_ns, duration_ms, width, height, fps, codec, bitrate, status, audio_state, fingerprint_key, indexed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(path) DO UPDATE SET
            size = excluded.size,
            mtime_ns = excluded.mtime_ns,
            duration_ms = excluded.duration_ms,
            width = excluded.width,
            height = excluded.height,
            fps = excluded.fps,
            codec = excluded.codec,
            bitrate = excluded.bitrate,
            status = excluded.status,
            audio_state = excluded.audio_state,
            fingerprint_key = excluded.fingerprint_key,
            indexed_at = excluded.indexed_at
         RETURNING id",
        params![
            path,
            i64::try_from(row.size).unwrap_or(i64::MAX),
            row.mtime_ns,
            row.duration_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            row.width,
            row.height,
            row.fps,
            row.codec,
            row.bitrate.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            row.status.as_str(),
            row.audio_state,
            row.fingerprint_key,
            row.indexed_at,
        ],
        |r| r.get(0),
    )?;
    Ok(FileId(u64::try_from(id).unwrap_or(0)))
}

/// Looks up a file by path without creating it.
pub fn find_file(conn: &Connection, path: &Path) -> Result<Option<FileRow>, StoreError> {
    let text = path.to_string_lossy().to_string();
    let mut stmt = conn.prepare(
        "SELECT id, path, size, mtime_ns, duration_ms, width, height, fps, codec, bitrate, status, audio_state, fingerprint_key, indexed_at
         FROM files WHERE path = ?1",
    )?;
    let mut rows = stmt.query([text])?;
    match rows.next()? {
        Some(row) => Ok(Some(read_file_row(row)?)),
        None => Ok(None),
    }
}

/// Lists every known file.
pub fn list_files(conn: &Connection) -> Result<Vec<FileRow>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, path, size, mtime_ns, duration_ms, width, height, fps, codec, bitrate, status, audio_state, fingerprint_key, indexed_at
         FROM files ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(read_file_row(row)?);
    }
    Ok(out)
}

fn read_file_row(row: &rusqlite::Row<'_>) -> Result<FileRow, StoreError> {
    let path: String = row.get(1)?;
    let status: String = row.get(10)?;
    Ok(FileRow {
        id: FileId(u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0)),
        path: PathBuf::from(path),
        size: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
        mtime_ns: row.get(3)?,
        duration_ms: row
            .get::<_, Option<i64>>(4)?
            .and_then(|v| u64::try_from(v).ok()),
        width: row.get(5)?,
        height: row.get(6)?,
        fps: row.get(7)?,
        codec: row.get(8)?,
        bitrate: row
            .get::<_, Option<i64>>(9)?
            .and_then(|v| u64::try_from(v).ok()),
        // An unrecognised status is a row this build cannot interpret, not a file that
        // failed to decode: mapping it to DecodeFailed made a newer schema look like a
        // library full of broken files.
        status: FileStatus::from_str_exact(&status).ok_or_else(|| StoreError::Corrupt {
            table: "files",
            detail: format!("unknown status {status}"),
        })?,
        audio_state: row.get(11)?,
        fingerprint_key: row.get(12)?,
        indexed_at: row.get(13)?,
    })
}

/// Replaces every visual sample of a file.
pub fn put_visual_samples(
    conn: &mut Connection,
    file: FileId,
    samples: &[VisualSample],
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM visual_samples WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
    )?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO visual_samples
                (file_id, sample_idx, ts_ms, phash, phash_flip, phash_crop, border_ltrb, quality,
                 phash_rot90, phash_rot270, phash_square)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (idx, s) in samples.iter().enumerate() {
            let crop = s.phash_cropped.map(PdqHash::to_bytes);
            let border = s.border.map(Border::to_bytes);
            let rot90 = s.phash_rot90.map(PdqHash::to_bytes);
            let rot270 = s.phash_rot270.map(PdqHash::to_bytes);
            let square = s.phash_square.map(PdqHash::to_bytes);
            stmt.execute(params![
                i64::try_from(file.0).unwrap_or(0),
                i64::try_from(idx).unwrap_or(i64::MAX),
                i64::try_from(s.ts_ms).unwrap_or(i64::MAX),
                s.phash.to_bytes().as_slice(),
                s.phash_flipped.to_bytes().as_slice(),
                crop.as_ref().map(|b| b.as_slice()),
                border.as_ref().map(|b| b.as_slice()),
                i64::from(s.quality),
                rot90.as_ref().map(|b| b.as_slice()),
                rot270.as_ref().map(|b| b.as_slice()),
                square.as_ref().map(|b| b.as_slice()),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Reads every visual sample of a file, ordered by index.
pub fn get_visual_samples(
    conn: &Connection,
    file: FileId,
) -> Result<Vec<VisualSample>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT ts_ms, phash, phash_flip, phash_crop, border_ltrb, quality,
                phash_rot90, phash_rot270, phash_square
         FROM visual_samples WHERE file_id = ?1 ORDER BY sample_idx",
    )?;
    let mut rows = stmt.query([i64::try_from(file.0).unwrap_or(0)])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let phash: Vec<u8> = row.get(1)?;
        let flip: Vec<u8> = row.get(2)?;
        let crop: Option<Vec<u8>> = row.get(3)?;
        let border: Option<Vec<u8>> = row.get(4)?;
        let rot90: Option<Vec<u8>> = row.get(6)?;
        let rot270: Option<Vec<u8>> = row.get(7)?;
        let square: Option<Vec<u8>> = row.get(8)?;
        out.push(VisualSample {
            ts_ms: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
            phash: PdqHash::from_bytes(&phash).ok_or(StoreError::Corrupt {
                table: "visual_samples",
                detail: "phash is not 32 bytes".into(),
            })?,
            phash_flipped: PdqHash::from_bytes(&flip).ok_or(StoreError::Corrupt {
                table: "visual_samples",
                detail: "phash_flip is not 32 bytes".into(),
            })?,
            phash_cropped: crop.as_deref().and_then(PdqHash::from_bytes),
            phash_rot90: rot90.as_deref().and_then(PdqHash::from_bytes),
            phash_rot270: rot270.as_deref().and_then(PdqHash::from_bytes),
            phash_square: square.as_deref().and_then(PdqHash::from_bytes),
            border: border.as_deref().and_then(Border::from_bytes),
            quality: u8::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
        });
    }
    Ok(out)
}

/// True when a file has visual samples but none of them carries the geometric
/// rotation views introduced with schema version six.
pub fn needs_visual_backfill(conn: &Connection, file: FileId) -> Result<bool, StoreError> {
    let (count, has_views): (i64, i64) = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(MAX(CASE WHEN phash_rot90 IS NOT NULL THEN 1 ELSE 0 END), 0)
         FROM visual_samples WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(count > 0 && has_views == 0)
}

/// Stores an audio word stream.
pub fn put_audio(conn: &Connection, file: FileId, fp: &AudioFingerprint) -> Result<(), StoreError> {
    let mut bytes = Vec::with_capacity(fp.words.len() * 4);
    for w in &fp.words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    conn.execute(
        "INSERT INTO audio_words (file_id, words, words_per_sec, state) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(file_id) DO UPDATE SET words = excluded.words, words_per_sec = excluded.words_per_sec, state = excluded.state",
        params![
            i64::try_from(file.0).unwrap_or(0),
            bytes,
            f64::from(fp.words_per_sec),
            fp.state.as_str(),
        ],
    )?;
    Ok(())
}

/// Reads an audio word stream.
pub fn get_audio(conn: &Connection, file: FileId) -> Result<Option<AudioFingerprint>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT words, words_per_sec, state FROM audio_words WHERE file_id = ?1")?;
    let row = stmt
        .query_row([i64::try_from(file.0).unwrap_or(0)], |row| {
            let bytes: Vec<u8> = row.get(0)?;
            let wps: f64 = row.get(1)?;
            let state: String = row.get(2)?;
            Ok((bytes, wps, state))
        })
        .optional()?;
    let Some((bytes, wps, state)) = row else {
        return Ok(None);
    };
    let words: Vec<AudioWord> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    Ok(Some(AudioFingerprint {
        words,
        #[allow(clippy::cast_possible_truncation)]
        words_per_sec: wps as f32,
        state: cs_core::fingerprint::AudioState::from_str_exact(&state)
            .unwrap_or(cs_core::fingerprint::AudioState::Failed),
    }))
}

/// Stores a dense embedding timeline and the grid it was sampled on.
pub fn put_dense(
    conn: &mut Connection,
    file: FileId,
    interval_ms: u32,
    frames: &[Option<QuantEmbedding>],
) -> Result<(), StoreError> {
    let timestamps: Vec<u64> = (0..frames.len())
        .map(|idx| (idx as u64).saturating_mul(u64::from(interval_ms)))
        .collect();
    put_dense_timed(conn, file, interval_ms, frames, &timestamps)
}

/// Stores a dense timeline together with the real timestamp of every slot.
pub fn put_dense_timed(
    conn: &mut Connection,
    file: FileId,
    interval_ms: u32,
    frames: &[Option<QuantEmbedding>],
    timestamps: &[u64],
) -> Result<(), StoreError> {
    // The grid row and the frames it describes are written in one transaction: a
    // failure between the two leaves a file that claims an interval but has no
    // frames, which makes every offset computed from it silently wrong.
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO dense_grids (file_id, interval_ms) VALUES (?1, ?2)
         ON CONFLICT(file_id) DO UPDATE SET interval_ms = excluded.interval_ms",
        params![i64::try_from(file.0).unwrap_or(0), i64::from(interval_ms)],
    )?;
    tx.execute(
        "DELETE FROM dense_frames WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
    )?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO dense_frames (file_id, frame_idx, embedding, ts_ms) VALUES (?1, ?2, ?3, ?4)",
        )?;
        // Inner empty slots are implied by their gap, but the trailing one is not:
        // a NULL row at the last index records the true length of the timeline so
        // that offset voting sees the same grid it produced.
        let last = frames.len().saturating_sub(1);
        for (idx, frame) in frames.iter().enumerate() {
            let is_last = idx == last;
            let bytes: Option<Vec<u8>> = frame.as_ref().map(|e| {
                // SQLite stores blobs as unsigned bytes; an int8 embedding is
                // reinterpreted on the way out.
                e.as_slice().iter().map(|v| *v as u8).collect()
            });
            if bytes.is_none() && !is_last {
                continue;
            }
            stmt.execute(params![
                i64::try_from(file.0).unwrap_or(0),
                i64::try_from(idx).unwrap_or(i64::MAX),
                bytes,
                i64::try_from(
                    timestamps
                        .get(idx)
                        .copied()
                        .unwrap_or_else(|| { (idx as u64).saturating_mul(u64::from(interval_ms)) })
                )
                .unwrap_or(i64::MAX),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// True when a dense embedding timeline has been stored for this file.
///
/// The grid row and frames are written in one transaction by [put_dense]. Older
/// databases may predate dense_grids but still hold dense_frames, so either table
/// with a row for the file counts as AI data present. This is the per-file switch
/// for incremental AI backfill: a missing timeline is filled without recomputing
/// the visual and audio fingerprints.
pub fn has_dense_timeline(conn: &Connection, file: FileId) -> Result<bool, StoreError> {
    let found: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dense_grids WHERE file_id = ?1)
             OR EXISTS(SELECT 1 FROM dense_frames WHERE file_id = ?1)",
        [i64::try_from(file.0).unwrap_or(0)],
        |row| row.get(0),
    )?;
    Ok(found != 0)
}

/// Reads the sampling interval a file's embeddings were produced on.
///
/// Returns None for a row written before the grid was recorded; callers then fall
/// back to recomputing it, which is what the old code did.
pub fn get_dense_interval(conn: &Connection, file: FileId) -> Result<Option<u32>, StoreError> {
    let mut stmt = conn.prepare("SELECT interval_ms FROM dense_grids WHERE file_id = ?1")?;
    let mut rows = stmt.query([i64::try_from(file.0).unwrap_or(0)])?;
    match rows.next()? {
        Some(row) => Ok(Some(u32::try_from(row.get::<_, i64>(0)?).unwrap_or(5000))),
        None => Ok(None),
    }
}

/// Reads a dense embedding timeline back into its original slot layout.
pub fn get_dense(
    conn: &Connection,
    file: FileId,
) -> Result<Vec<Option<QuantEmbedding>>, StoreError> {
    Ok(get_dense_with_times(conn, file)?.0)
}

/// Reads a dense timeline and the timestamp of every slot.
///
/// Old rows have NULL timestamps and fall back to the nominal grid; new rows
/// carry the real keyframe presentation time so offsets are not quantised to the
/// sampling interval.
pub fn get_dense_with_times(
    conn: &Connection,
    file: FileId,
) -> Result<(Vec<Option<QuantEmbedding>>, Vec<u64>), StoreError> {
    let interval = get_dense_interval(conn, file)?.unwrap_or(5000);
    let mut stmt = conn.prepare(
        "SELECT frame_idx, embedding, ts_ms FROM dense_frames WHERE file_id = ?1 ORDER BY frame_idx",
    )?;
    let mut rows = stmt.query([i64::try_from(file.0).unwrap_or(0)])?;
    let mut pairs: Vec<(usize, Option<QuantEmbedding>, Option<u64>)> = Vec::new();
    while let Some(row) = rows.next()? {
        let idx = usize::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
        let blob: Option<Vec<u8>> = row.get(1)?;
        let ts = row
            .get::<_, Option<i64>>(2)?
            .and_then(|v| u64::try_from(v).ok());
        let decoded = blob.and_then(|bytes| {
            let signed: Vec<i8> = bytes.iter().map(|b| *b as i8).collect();
            QuantEmbedding::from_slice(&signed)
        });
        pairs.push((idx, decoded, ts));
    }
    if pairs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let max = pairs.iter().map(|(i, _, _)| *i).max().unwrap_or(0);
    let mut out = vec![None; max + 1];
    let mut times = vec![0u64; max + 1];
    for (idx, e, ts) in pairs {
        out[idx] = e;
        times[idx] = ts.unwrap_or_else(|| (idx as u64).saturating_mul(u64::from(interval)));
    }
    Ok((out, times))
}

/// Number of dense timeline slots (including implicit empty slots).
pub fn dense_frame_count(conn: &Connection, file: FileId) -> Result<usize, StoreError> {
    let max: Option<i64> = conn.query_row(
        "SELECT MAX(frame_idx) FROM dense_frames WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
        |row| row.get(0),
    )?;
    Ok(max.and_then(|v| usize::try_from(v + 1).ok()).unwrap_or(0))
}

/// Reads only the stored dense timestamps (no embedding blobs).
pub fn get_dense_timestamps(conn: &Connection, file: FileId) -> Result<Vec<u64>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT frame_idx, ts_ms FROM dense_frames WHERE file_id = ?1 ORDER BY frame_idx",
    )?;
    let mut rows = stmt.query([i64::try_from(file.0).unwrap_or(0)])?;
    let mut pairs = Vec::new();
    let mut max = 0usize;
    while let Some(row) = rows.next()? {
        let idx = usize::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
        let ts = row
            .get::<_, Option<i64>>(1)?
            .and_then(|v| u64::try_from(v).ok());
        if let Some(ts) = ts {
            max = max.max(idx);
            pairs.push((idx, ts));
        }
    }
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = vec![0u64; max + 1];
    for (idx, ts) in pairs {
        out[idx] = ts;
    }
    Ok(out)
}

/// True when a stored dense timeline has frames but lacks real timestamps.
pub fn needs_dense_timestamp_backfill(conn: &Connection, file: FileId) -> Result<bool, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dense_frames
         WHERE file_id = ?1 AND embedding IS NOT NULL AND ts_ms IS NULL",
        [i64::try_from(file.0).unwrap_or(0)],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Writes real timestamps for an existing dense timeline without touching embeddings.
pub fn update_dense_timestamps(
    conn: &mut Connection,
    file: FileId,
    timestamps: &[u64],
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    {
        let mut stmt =
            tx.prepare("UPDATE dense_frames SET ts_ms = ?3 WHERE file_id = ?1 AND frame_idx = ?2")?;
        for (idx, ts) in timestamps.iter().enumerate() {
            stmt.execute(params![
                i64::try_from(file.0).unwrap_or(0),
                i64::try_from(idx).unwrap_or(i64::MAX),
                i64::try_from(*ts).unwrap_or(i64::MAX),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Replaces the dense PDQ sequence of a file.
pub fn put_dense_visual(
    conn: &mut Connection,
    file: FileId,
    samples: &[Option<DenseVisualSample>],
    timestamps: &[u64],
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM dense_visual WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
    )?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO dense_visual (file_id, frame_idx, ts_ms, phash, phash_rot90, phash_rot270, quality)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (idx, sample) in samples.iter().enumerate() {
            let Some(s) = sample else { continue };
            let rot90 = s.phash_rot90.map(PdqHash::to_bytes);
            let rot270 = s.phash_rot270.map(PdqHash::to_bytes);
            stmt.execute(params![
                i64::try_from(file.0).unwrap_or(0),
                i64::try_from(idx).unwrap_or(i64::MAX),
                i64::try_from(timestamps.get(idx).copied().unwrap_or(0)).unwrap_or(0),
                s.phash.to_bytes().as_slice(),
                rot90.as_ref().map(|b| b.as_slice()),
                rot270.as_ref().map(|b| b.as_slice()),
                i64::from(s.quality),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Reads the dense PDQ sequence and its timestamps.
pub fn get_dense_visual(
    conn: &Connection,
    file: FileId,
) -> Result<(Vec<Option<DenseVisualSample>>, Vec<u64>), StoreError> {
    let mut stmt = conn.prepare(
        "SELECT frame_idx, ts_ms, phash, phash_rot90, phash_rot270, quality
         FROM dense_visual WHERE file_id = ?1 ORDER BY frame_idx",
    )?;
    let mut rows = stmt.query([i64::try_from(file.0).unwrap_or(0)])?;
    let mut raw = Vec::new();
    let mut max = 0usize;
    while let Some(row) = rows.next()? {
        let idx = usize::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
        let ts = u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0);
        let phash: Vec<u8> = row.get(2)?;
        let rot90: Option<Vec<u8>> = row.get(3)?;
        let rot270: Option<Vec<u8>> = row.get(4)?;
        let quality = u8::try_from(row.get::<_, i64>(5)?).unwrap_or(0);
        let Some(phash) = PdqHash::from_bytes(&phash) else {
            return Err(StoreError::Corrupt {
                table: "dense_visual",
                detail: "phash is not 32 bytes".into(),
            });
        };
        max = max.max(idx);
        raw.push((
            idx,
            ts,
            DenseVisualSample {
                phash,
                phash_rot90: rot90.as_deref().and_then(PdqHash::from_bytes),
                phash_rot270: rot270.as_deref().and_then(PdqHash::from_bytes),
                quality,
            },
        ));
    }
    if raw.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut samples = vec![None; max + 1];
    let mut times = vec![0u64; max + 1];
    for (idx, ts, sample) in raw {
        samples[idx] = Some(sample);
        times[idx] = ts;
    }
    Ok((samples, times))
}

/// True when a dense PDQ sequence is stored for this file.
pub fn has_dense_visual(conn: &Connection, file: FileId) -> Result<bool, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dense_visual WHERE file_id = ?1",
        [i64::try_from(file.0).unwrap_or(0)],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Per-file fingerprint counters, used by the desktop detail panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FingerprintStat {
    /// Number of visual samples stored.
    pub samples: usize,
    /// Number of audio chroma words stored.
    pub words: usize,
    /// Audio fingerprint state name, when a stream was stored.
    pub audio_state: Option<String>,
    /// Number of non empty dense embedding slots.
    pub dense_frames: usize,
    /// Dense sampling interval in milliseconds, when recorded.
    pub dense_interval_ms: Option<u32>,
}

/// Reads the fingerprint counters of every file in one query.
///
/// The detail panel shows these for whichever file is selected, so they are read
/// for the whole library at once: one query per selection would put a SQLite round
/// trip inside the per frame UI callback.
pub fn fingerprint_stats(
    conn: &Connection,
) -> Result<std::collections::HashMap<FileId, FingerprintStat>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT f.id,
                (SELECT COUNT(*) FROM visual_samples v WHERE v.file_id = f.id),
                (SELECT LENGTH(w.words) / 4 FROM audio_words w WHERE w.file_id = f.id),
                (SELECT w.state FROM audio_words w WHERE w.file_id = f.id),
                (SELECT COUNT(*) FROM dense_frames d
                  WHERE d.file_id = f.id AND d.embedding IS NOT NULL),
                (SELECT g.interval_ms FROM dense_grids g WHERE g.file_id = f.id)
         FROM files f ORDER BY f.id",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let id = FileId(u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0));
        out.insert(
            id,
            FingerprintStat {
                samples: usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                words: usize::try_from(row.get::<_, i64>(2).unwrap_or(0)).unwrap_or(0),
                audio_state: row.get(3)?,
                dense_frames: usize::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
                dense_interval_ms: row
                    .get::<_, Option<i64>>(5)?
                    .and_then(|v| u32::try_from(v).ok()),
            },
        );
    }
    Ok(out)
}

/// Deletes every stored pair and group.
///
/// Used when the comparison settings changed: the stored relations were decided under
/// the previous thresholds and reusing them would present stale verdicts as current
/// results.
pub fn clear_results(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM groups", [])?;
    tx.execute("DELETE FROM pairs", [])?;
    tx.commit()?;
    Ok(())
}

/// Reads the settings key the stored pairs were produced with.
pub fn stored_settings_key(conn: &Connection) -> Result<Option<String>, StoreError> {
    crate::schema::meta_get(conn, "settings_key")
}

/// Records the settings key the current pairs were produced with.
pub fn remember_settings_key(conn: &Connection, key: &str) -> Result<(), StoreError> {
    crate::schema::meta_set(conn, "settings_key", key)
}

/// Replaces every stored pair.
pub fn replace_pairs(
    conn: &mut Connection,
    pairs: &[PairMatch],
    settings_key: &str,
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM pairs", [])?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO pairs (a_id, b_id, kind, clip_is, offset_ms, segments, clip_segments, visual_score, audio_score, ai_score, algorithms, settings_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for p in pairs {
            // A serialization failure must not be swallowed: writing an empty blob stores a
            // pair whose shared intervals silently vanish, and every later read believes it.
            let segments = serde_json::to_vec(&p.segments).map_err(|e| StoreError::Corrupt {
                table: "pairs",
                detail: e.to_string(),
            })?;
            let clip_segments =
                serde_json::to_vec(&p.clip_segments).map_err(|e| StoreError::Corrupt {
                    table: "pairs",
                    detail: e.to_string(),
                })?;
            stmt.execute(params![
                i64::try_from(p.a.0).unwrap_or(0),
                i64::try_from(p.b.0).unwrap_or(0),
                p.kind.as_str(),
                p.clip_is.as_str(),
                i64::try_from(p.offset_ms).unwrap_or(i64::MAX),
                segments,
                clip_segments,
                p.evidence.visual_score,
                p.evidence.audio_score,
                p.evidence.ai_score,
                i64::from(p.evidence.algorithms.0),
                settings_key,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Reads every stored pair.
pub fn list_pairs(conn: &Connection) -> Result<Vec<PairMatch>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT a_id, b_id, kind, clip_is, offset_ms, segments, clip_segments, visual_score, audio_score, ai_score, algorithms
         FROM pairs ORDER BY a_id, b_id",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let kind: String = row.get(2)?;
        let clip_is: String = row.get(3)?;
        let segments_blob: Vec<u8> = row.get(5)?;
        let clip_blob: Option<Vec<u8>> = row.get(6)?;
        let clip_segments = clip_blob
            .and_then(|b| serde_json::from_slice::<Vec<TimeRange>>(&b).ok())
            .unwrap_or_default();
        out.push(PairMatch {
            a: FileId(u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0)),
            b: FileId(u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0)),
            kind: RelationKind::from_str_exact(&kind).unwrap_or(RelationKind::Similar),
            clip_is: Side::from_str_exact(&clip_is).unwrap_or(Side::A),
            offset_ms: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            segments: serde_json::from_slice::<Vec<TimeRange>>(&segments_blob).unwrap_or_default(),
            clip_segments,
            evidence: cs_core::MatchEvidence {
                visual_score: row.get::<_, Option<f64>>(7)?.unwrap_or(0.0) as f32,
                audio_score: row.get::<_, Option<f64>>(8)?.map(|v| v as f32),
                ai_score: row.get::<_, Option<f64>>(9)?.map(|v| v as f32),
                algorithms: cs_core::AlgorithmFlags(
                    u8::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
                ),
            },
        });
    }
    Ok(out)
}

/// Replaces every stored group.
pub fn replace_groups(conn: &mut Connection, groups: &[Group]) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM groups", [])?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO groups (group_id, seq, file_id, role, offset_ms, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        // The sequence column records the order the clusterer produced, with the
        // source first; without it a read would order members alphabetically by
        // role and put every clip ahead of its source.
        for g in groups {
            for (seq, m) in g.members.iter().enumerate() {
                let seq = i64::try_from(seq).unwrap_or(i64::MAX);
                stmt.execute(params![
                    i64::from(g.id),
                    seq,
                    i64::try_from(m.file.0).unwrap_or(0),
                    m.role.as_str(),
                    m.offset_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
                    g.kind.as_str(),
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Reads stored groups back into typed groups.
///
/// The relation kind is read from the database rather than re-derived, because the
/// kind is a decision that was made when the pairs were compared: recomputing it
/// from members alone cannot distinguish a containment group from a similarity
/// group.
pub fn list_groups(conn: &Connection) -> Result<Vec<Group>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT group_id, file_id, role, offset_ms, kind FROM groups ORDER BY group_id, seq",
    )?;
    let mut rows = stmt.query([])?;
    let mut out: Vec<Group> = Vec::new();
    while let Some(row) = rows.next()? {
        let gid = u32::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
        let role: String = row.get(2)?;
        let kind_text: String = row.get(4)?;
        let kind = RelationKind::from_str_exact(&kind_text).unwrap_or(RelationKind::Similar);
        let member = GroupMember {
            file: FileId(u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0)),
            role: MemberRole::from_str_exact(&role).unwrap_or(MemberRole::Copy),
            offset_ms: row
                .get::<_, Option<i64>>(3)?
                .and_then(|v| u64::try_from(v).ok()),
            shared: Vec::new(),
        };
        match out.last_mut() {
            Some(g) if g.id == gid => g.members.push(member),
            _ => out.push(Group {
                id: gid,
                kind,
                source: FileId(0),
                members: vec![member],
            }),
        }
    }
    for g in &mut out {
        if let Some(src) = g
            .members
            .iter()
            .find(|m| m.role == MemberRole::Source)
            .map(|m| m.file)
        {
            g.source = src;
        } else if let Some(first) = g.members.first() {
            g.source = first.file;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_memory;

    fn row(path: &str, size: u64) -> FileRow {
        FileRow {
            id: FileId(0),
            path: PathBuf::from(path),
            size,
            mtime_ns: 1,
            duration_ms: Some(60_000),
            width: Some(1920),
            height: Some(1080),
            fps: Some(29.97),
            codec: Some("h264".into()),
            bitrate: Some(5_000_000),
            status: FileStatus::Ok,
            audio_state: Some("ok".into()),
            fingerprint_key: Some("key".into()),
            indexed_at: Some(1),
        }
    }

    #[test]
    fn upsert_is_idempotent_and_reuses_the_id() {
        let conn = open_memory().unwrap();
        let a = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let b = upsert_file(&conn, &row("a.mp4", 20)).unwrap();
        assert_eq!(a, b);
        let found = find_file(&conn, Path::new("a.mp4")).unwrap().unwrap();
        assert_eq!(found.size, 20);
    }

    #[test]
    fn visual_samples_round_trip() {
        let mut conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let sample = VisualSample {
            ts_ms: 500,
            phash: PdqHash([1, 2, 3, 4]),
            phash_flipped: PdqHash([5, 6, 7, 8]),
            phash_cropped: Some(PdqHash([9, 10, 11, 12])),
            phash_rot90: Some(PdqHash([13, 14, 15, 16])),
            phash_rot270: Some(PdqHash([17, 18, 19, 20])),
            phash_square: Some(PdqHash([21, 22, 23, 24])),
            border: Some(Border {
                left: 1,
                right: 1,
                top: 2,
                bottom: 2,
            }),
            quality: 77,
        };
        put_visual_samples(&mut conn, id, &[sample.clone()]).unwrap();
        let back = get_visual_samples(&conn, id).unwrap();
        assert_eq!(back, vec![sample]);
        assert!(!needs_visual_backfill(&conn, id).unwrap());
    }

    #[test]
    fn dense_timestamps_round_trip_and_detect_missing_metadata() {
        let mut conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let frames = vec![
            Some(cs_core::QuantEmbedding::default()),
            Some(cs_core::QuantEmbedding::default()),
            Some(cs_core::QuantEmbedding::default()),
        ];
        let times = vec![0u64, 4700, 10350];
        put_dense_timed(&mut conn, id, 5000, &frames, &times).unwrap();
        let (back, back_times) = get_dense_with_times(&conn, id).unwrap();
        assert_eq!(back, frames);
        assert_eq!(back_times, times);
        assert!(!needs_dense_timestamp_backfill(&conn, id).unwrap());
        conn.execute(
            "UPDATE dense_frames SET ts_ms = NULL WHERE file_id = ?1",
            [id.0 as i64],
        )
        .unwrap();
        assert!(needs_dense_timestamp_backfill(&conn, id).unwrap());
        update_dense_timestamps(&mut conn, id, &times).unwrap();
        assert!(!needs_dense_timestamp_backfill(&conn, id).unwrap());
        assert_eq!(get_dense_with_times(&conn, id).unwrap().1, times);
    }

    #[test]
    fn audio_round_trip() {
        let conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let fp = AudioFingerprint {
            words: vec![1, 2, 3, 4],
            words_per_sec: 8.077,
            state: cs_core::AudioState::Ok,
        };
        put_audio(&conn, id, &fp).unwrap();
        let back = get_audio(&conn, id).unwrap().unwrap();
        assert_eq!(back.words, fp.words);
        assert!((back.words_per_sec - 8.077).abs() < 1e-3);
    }

    #[test]
    fn missing_audio_returns_none() {
        let conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        assert!(get_audio(&conn, id).unwrap().is_none());
    }

    #[test]
    fn dense_timeline_preserves_empty_slots() {
        let mut conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let mut frames: Vec<Option<QuantEmbedding>> = vec![None; 3];
        frames[1] = Some(QuantEmbedding::default());
        put_dense(&mut conn, id, 5000, &frames).unwrap();
        let back = get_dense(&conn, id).unwrap();
        assert_eq!(back.len(), 3);
        assert!(back[0].is_none());
        assert!(back[1].is_some());
        assert!(back[2].is_none());
    }

    #[test]
    fn dense_timeline_presence_distinguishes_base_fingerprints_from_ai_data() {
        let mut conn = open_memory().unwrap();
        let id = upsert_file(&conn, &row("a.mp4", 10)).unwrap();
        let other = upsert_file(&conn, &row("b.mp4", 10)).unwrap();
        assert!(
            !has_dense_timeline(&conn, id).unwrap(),
            "a base row without dense embeddings must be reported as missing AI data"
        );
        let frames = vec![Some(QuantEmbedding::default())];
        put_dense(&mut conn, id, 5000, &frames).unwrap();
        assert!(has_dense_timeline(&conn, id).unwrap());
        assert!(
            !has_dense_timeline(&conn, other).unwrap(),
            "having AI data on one file must not hide missing data on another"
        );
    }

    #[test]
    fn pairs_replace_round_trip() {
        let mut conn = open_memory().unwrap();
        for name in ["a.mp4", "b.mp4"] {
            upsert_file(&conn, &row(name, 1)).unwrap();
        }
        let ids: Vec<u64> = list_files(&conn).unwrap().iter().map(|f| f.id.0).collect();
        let p = PairMatch {
            a: FileId(ids[0]),
            b: FileId(ids[1]),
            kind: RelationKind::SubClip,
            clip_is: Side::B,
            offset_ms: 12_345,
            segments: vec![TimeRange::new(0, 1000)],
            clip_segments: vec![TimeRange::new(0, 1000)],
            evidence: cs_core::MatchEvidence {
                visual_score: 0.9,
                audio_score: Some(0.95),
                ai_score: None,
                algorithms: cs_core::AlgorithmFlags::AUDIO,
            },
        };
        let single = std::slice::from_ref(&p);
        replace_pairs(&mut conn, single, "settings").unwrap();
        let back = list_pairs(&conn).unwrap();
        assert_eq!(back, vec![p]);
    }

    #[test]
    fn groups_replace_round_trip() {
        let mut conn = open_memory().unwrap();
        for name in ["a.mp4", "b.mp4"] {
            upsert_file(&conn, &row(name, 1)).unwrap();
        }
        let ids: Vec<u64> = list_files(&conn).unwrap().iter().map(|f| f.id.0).collect();
        let g = Group {
            id: 1,
            kind: RelationKind::SubClip,
            source: FileId(ids[0]),
            members: vec![
                GroupMember {
                    file: FileId(ids[0]),
                    role: MemberRole::Source,
                    offset_ms: None,
                    shared: Vec::new(),
                },
                GroupMember {
                    file: FileId(ids[1]),
                    role: MemberRole::Clip,
                    offset_ms: Some(500),
                    shared: Vec::new(),
                },
            ],
        };
        replace_groups(&mut conn, std::slice::from_ref(&g)).unwrap();
        let back = list_groups(&conn).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].kind, RelationKind::SubClip);
        assert_eq!(back[0].source, FileId(ids[0]));
        assert_eq!(back[0].members.len(), 2);
        assert_eq!(back[0].members[0].role, MemberRole::Source);
        assert_eq!(back[0].members[1].offset_ms, Some(500));
    }

    #[test]
    fn the_settings_key_round_trips_and_clearing_drops_results() {
        // The key row is what makes a threshold change discard stale verdicts; if it were
        // never read back the whole invalidation would be a no-op.
        let mut conn = open_memory().unwrap();
        assert!(stored_settings_key(&conn).unwrap().is_none());
        remember_settings_key(&conn, "settings-a").unwrap();
        assert_eq!(
            stored_settings_key(&conn).unwrap().as_deref(),
            Some("settings-a")
        );

        for name in ["a.mp4", "b.mp4"] {
            upsert_file(&conn, &row(name, 1)).unwrap();
        }
        let p = PairMatch {
            a: FileId(1),
            b: FileId(2),
            kind: RelationKind::SubClip,
            clip_is: Side::B,
            offset_ms: 1,
            segments: vec![TimeRange::new(0, 1000)],
            clip_segments: Vec::new(),
            evidence: cs_core::MatchEvidence::default(),
        };
        replace_pairs(&mut conn, std::slice::from_ref(&p), "settings-a").unwrap();
        assert_eq!(list_pairs(&conn).unwrap().len(), 1);
        clear_results(&mut conn).unwrap();
        assert!(list_pairs(&conn).unwrap().is_empty());
        assert!(list_groups(&conn).unwrap().is_empty());
    }

    #[test]
    fn list_files_is_ordered() {
        let conn = open_memory().unwrap();
        upsert_file(&conn, &row("b.mp4", 1)).unwrap();
        upsert_file(&conn, &row("a.mp4", 1)).unwrap();
        let files = list_files(&conn).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files[0].id < files[1].id);
    }
}
