//! Errors raised by the domain layer.

/// Errors that the core crate itself can raise.
///
/// Decoding failures are reported by cs-media and storage failures by cs-store,
/// each with its own error enum; they only convert into this type for
/// configuration problems.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The configuration file could not be parsed.
    #[error("config parse error: {0}")]
    Toml(#[from] toml::de::Error),

    /// The configuration could not be serialized.
    #[error("config serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    /// The configuration file could not be read or written.
    #[error("config io error: {0}")]
    Io(#[from] std::io::Error),

    /// A configuration value was outside its documented range.
    #[error("invalid config: {field} = {value} (expected {expected})")]
    InvalidConfig {
        /// Name of the offending field.
        field: &'static str,
        /// The value that was supplied.
        value: String,
        /// Human readable description of the accepted range.
        expected: &'static str,
    },
}
