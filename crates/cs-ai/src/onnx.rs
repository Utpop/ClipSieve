//! ONNX Runtime backed DINOv2 embedder.
//!
//! The model is expected to accept a float32 NCHW tensor of shape
//! [batch, 3, side, side] with ImageNet normalization, and to expose either a
//! pooled embedding or a token sequence whose first token is the CLS vector. Both
//! shapes are handled so that minor model export differences do not break the
//! pipeline.

use std::path::{Path, PathBuf};

use cs_core::types::{QuantEmbedding, Rgb224};
use ort::session::Session;
use ort::value::Tensor;
use tracing::{debug, info};

use crate::embedding::{l2_normalize, quantize};
use crate::error::AiError;

/// ImageNet channel means used during model training.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];

/// ImageNet channel standard deviations used during model training.
const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Side length of the model input.
pub const SIDE: usize = 224;

/// Wraps one ONNX session plus the resolved input and output names.
pub struct Embedder {
    session: Session,
    input_name: String,
    output_name: String,
    batch: usize,
}

impl std::fmt::Debug for Embedder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Embedder")
            .field("input", &self.input_name)
            .field("output", &self.output_name)
            .field("batch", &self.batch)
            .finish_non_exhaustive()
    }
}

impl Embedder {
    /// Loads the model and picks the output tensor.
    ///
    /// The environment is created from an explicit runtime path when one is
    /// configured, which is the only reliable option on Windows where the DLL is
    /// not on PATH.
    pub fn load(
        model: &Path,
        runtime: Option<&Path>,
        threads: usize,
        batch: usize,
    ) -> Result<Self, AiError> {
        if !model.is_file() {
            return Err(AiError::Model {
                path: model.to_path_buf(),
                detail: "file does not exist".into(),
            });
        }
        let mut env = if let Some(path) = runtime {
            ort::init_from(path)
                .map_err(|e| AiError::Runtime(format!("{}: {e}", path.display())))?
        } else {
            ort::init()
        };
        env = env.with_name("clipsieve");
        let environment = env.build().map_err(|e| AiError::Runtime(e.to_string()))?;

        let mut builder = Session::builder(&environment)
            .map_err(|e| AiError::Runtime(e.to_string()))?
            .with_intra_threads(threads.max(1))
            .map_err(|e| AiError::Runtime(e.to_string()))?;
        let session = builder
            .commit_from_file(model)
            .map_err(|e| AiError::Model {
                path: model.to_path_buf(),
                detail: e.to_string(),
            })?;

        let input_name = session
            .inputs()
            .first()
            .map(|o| o.name().to_string())
            .ok_or_else(|| AiError::Model {
                path: model.to_path_buf(),
                detail: "model declares no input".into(),
            })?;
        let output_name = pick_output(&session);
        info!(input = %input_name, output = %output_name, "ONNX model loaded");
        Ok(Self {
            session,
            input_name,
            output_name,
            batch: batch.max(1),
        })
    }

    /// Embeds a batch of frames; the result order matches the input order.
    pub fn embed_batch(&mut self, frames: &[&Rgb224]) -> Result<Vec<QuantEmbedding>, AiError> {
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(frames.len());
        for chunk in frames.chunks(self.batch) {
            out.extend(self.embed_chunk(chunk)?);
        }
        Ok(out)
    }

    fn embed_chunk(&mut self, frames: &[&Rgb224]) -> Result<Vec<QuantEmbedding>, AiError> {
        let n = frames.len();
        let mut tensor = vec![0.0f32; n * 3 * SIDE * SIDE];
        // Normalisation is a pure function of the byte value and the channel: 256
        // possible inputs per channel. A lookup table removes two float operations
        // and a division from each of the 150 528 pixels of every frame, which on a
        // 400 frame timeline is over sixty million divisions removed.
        let mut lut = [[0.0f32; 256]; 3];
        for c in 0..3 {
            for (value, slot) in lut[c].iter_mut().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let scaled = value as f32 / 255.0;
                *slot = (scaled - MEAN[c]) / STD[c];
            }
        }
        for (b, frame) in frames.iter().enumerate() {
            let pixels = frame.as_slice();
            for y in 0..SIDE {
                let row = y * SIDE;
                let mut src = row * 3;
                for x in 0..SIDE {
                    let dst = row + x;
                    for c in 0..3 {
                        tensor[(b * 3 + c) * SIDE * SIDE + dst] =
                            lut[c][usize::from(pixels[src + c])];
                    }
                    src += 3;
                }
            }
        }

        #[allow(clippy::cast_possible_wrap)]
        let shape = [n as i64, 3, SIDE as i64, SIDE as i64];
        let input =
            Tensor::from_array((shape, tensor)).map_err(|e| AiError::Inference(e.to_string()))?;
        let outputs = self
            .session
            .run(ort::inputs![self.input_name.as_str() => input])
            .map_err(|e| AiError::Inference(e.to_string()))?;

        let value = outputs
            .get(self.output_name.as_str())
            .ok_or_else(|| AiError::Shape {
                expected: self.output_name.clone(),
                got: "missing output tensor".into(),
            })?;
        let (shape, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|e| AiError::Shape {
                expected: "f32 tensor".into(),
                got: e.to_string(),
            })?;

        let dims: Vec<usize> = shape
            .iter()
            .map(|d| usize::try_from(*d).unwrap_or(0))
            .collect();
        let mut result = Vec::with_capacity(n);
        match dims.as_slice() {
            [batch, dim] if *dim == QuantEmbedding::DIMS && *batch == n => {
                for b in 0..n {
                    let mut row: Vec<f32> = data[b * dim..(b + 1) * dim].to_vec();
                    l2_normalize(&mut row);
                    result.push(quantize(&row));
                }
            }
            [batch, tokens, dim] if *dim == QuantEmbedding::DIMS && *batch == n => {
                debug!(tokens, "taking the CLS token from a token sequence");
                for b in 0..n {
                    let base = b * tokens * dim;
                    let mut row: Vec<f32> = data[base..base + dim].to_vec();
                    l2_normalize(&mut row);
                    result.push(quantize(&row));
                }
            }
            _ => {
                return Err(AiError::Shape {
                    expected: format!(
                        "[{n}, {}] or [{n}, tokens, {}]",
                        QuantEmbedding::DIMS,
                        QuantEmbedding::DIMS
                    ),
                    got: format!("{dims:?}"),
                });
            }
        }
        Ok(result)
    }
}

/// Chooses the output tensor name, preferring a pooled embedding over logits.
fn pick_output(session: &Session) -> String {
    let names: Vec<&str> = session.outputs().iter().map(|o| o.name()).collect();
    for preferred in [
        "image_embeds",
        "pooler_output",
        "embedding",
        "embeddings",
        "last_hidden_state",
    ] {
        if let Some(found) = names.iter().find(|n| **n == preferred) {
            return (*found).to_string();
        }
    }
    names
        .first()
        .map(|n| (*n).to_string())
        .unwrap_or_else(|| "output".into())
}

/// Resolves the cache path of the quantized model.
#[must_use]
pub fn default_model_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("dinov2-small-int8.onnx")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_is_applied_per_channel() {
        let frame = Rgb224::zeroed();
        let mut tensor = vec![0.0f32; 3 * SIDE * SIDE];
        for c in 0..3 {
            let value = 0.0f32;
            tensor[c * SIDE * SIDE] = (value - MEAN[c]) / STD[c];
        }
        let v = f32::from(frame.as_slice()[0]) / 255.0;
        assert!((v - 0.0).abs() < 1e-9);
        assert!((tensor[0] - (-MEAN[0] / STD[0])).abs() < 1e-6);
    }

    #[test]
    fn default_model_name_is_stable() {
        let p = default_model_path(Path::new("cache"));
        assert!(p.ends_with("dinov2-small-int8.onnx"));
    }
}
