//! Errors raised by the embedding layer.

/// Failures that can occur while loading the model or running inference.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    /// The ONNX runtime dynamic library could not be loaded.
    #[error("ONNX runtime load failed: {0}; place the onnxruntime library in cache/ai or set ai.runtime_path")]
    Runtime(String),

    /// The model file is missing or unreadable.
    #[error("model load failed ({path}): {detail}")]
    Model {
        /// Model path that was attempted.
        path: std::path::PathBuf,
        /// Underlying description.
        detail: String,
    },

    /// Inference failed for a batch.
    #[error("inference failed: {0}")]
    Inference(String),

    /// The model produced an unexpected tensor shape.
    #[error("unexpected model output shape: expected {expected}, got {got}")]
    Shape {
        /// Shape description that was expected.
        expected: String,
        /// Shape description that was observed.
        got: String,
    },

    /// This build was compiled without the ONNX backend.
    #[error("this build has no ONNX backend (feature = onnx)")]
    BackendDisabled,
}
