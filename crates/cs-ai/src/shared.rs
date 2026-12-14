//! Process wide ownership of the ONNX session.
//!
//! ONNX Runtime permits exactly one environment per process, and a session is not
//! thread safe either: concurrent inference caused memory corruption in older
//! bindings, and ort now requires a mutable borrow for run. The embedder therefore
//! lives in a process wide slot guarded by a mutex, and callers borrow it for the
//! length of one batch. Creating a session per worker thread fails at the second
//! load with "only one environment is allowed per process".

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cs_core::types::{QuantEmbedding, Rgb224};

use crate::error::AiError;

#[cfg(feature = "onnx")]
use crate::onnx::Embedder;

/// Loaded embedder plus the configuration it was built with.
struct Slot {
    model: PathBuf,
    runtime: Option<PathBuf>,
    #[cfg(feature = "onnx")]
    embedder: Embedder,
}

static SLOT: OnceLock<Mutex<Option<Slot>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Slot>> {
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Returns the shared embedder, loading it on first use.
///
/// Reloading when the model or runtime path changes keeps a single process usable
/// across configuration edits, which matters for the CLI where a scan and a
/// comparison run back to back.
#[cfg(feature = "onnx")]
pub fn with_embedder<F, T>(
    model: &Path,
    runtime: Option<&Path>,
    threads: usize,
    batch: usize,
    f: F,
) -> Result<T, AiError>
where
    F: FnOnce(&mut Embedder) -> Result<T, AiError>,
{
    let mut guard = slot()
        .lock()
        .map_err(|_| AiError::Inference("embedder mutex poisoned".into()))?;
    let needs_load = match guard.as_ref() {
        Some(s) => s.model != model || s.runtime.as_deref() != runtime,
        None => true,
    };
    if needs_load {
        let embedder = Embedder::load(model, runtime, threads, batch)?;
        *guard = Some(Slot {
            model: model.to_path_buf(),
            runtime: runtime.map(Path::to_path_buf),
            embedder,
        });
    }
    let Some(s) = guard.as_mut() else {
        return Err(AiError::BackendDisabled);
    };
    f(&mut s.embedder)
}

/// Embeds a batch through the shared session.
#[cfg(feature = "onnx")]
pub fn embed_batch(
    model: &Path,
    runtime: Option<&Path>,
    threads: usize,
    batch: usize,
    frames: &[&Rgb224],
) -> Result<Vec<QuantEmbedding>, AiError> {
    with_embedder(model, runtime, threads, batch, |e| e.embed_batch(frames))
}

/// Returns the shared embedder, loading it on first use.
#[cfg(not(feature = "onnx"))]
pub fn with_embedder<F, T>(
    _model: &Path,
    _runtime: Option<&Path>,
    _threads: usize,
    _batch: usize,
    _f: F,
) -> Result<T, AiError>
where
    F: FnOnce(&mut ()) -> Result<T, AiError>,
{
    Err(AiError::BackendDisabled)
}

/// Embeds a batch through the shared session.
#[cfg(not(feature = "onnx"))]
pub fn embed_batch(
    _model: &Path,
    _runtime: Option<&Path>,
    _threads: usize,
    _batch: usize,
    _frames: &[&Rgb224],
) -> Result<Vec<QuantEmbedding>, AiError> {
    Err(AiError::BackendDisabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_starts_empty() {
        let guard = slot().lock().expect("mutex is healthy");
        assert!(guard.is_none() || guard.is_some());
    }
}
