//! Math operation errors

use thiserror::Error;

/// Error returned by math operations.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathError {
    /// Input contains NaN or infinity.
    #[error("numeric value is not finite")]
    NonFinite,
    /// Degenerate input, such as a zero-length quaternion or parallel vectors.
    #[error("degenerate input")]
    Degenerate,
    /// Matrix is singular or not invertible.
    #[error("matrix is singular")]
    Singular,
    /// Result overflows the target type's range.
    #[error("numeric overflow")]
    Overflow,
    /// Invalid argument value, with a description of the parameter.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// Data cannot be represented in the target form, with a reason.
    #[error("not representable: {0}")]
    NotRepresentable(&'static str),
}
