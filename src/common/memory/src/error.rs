//! Memory allocation errors

use thiserror::Error;

/// Error returned by allocator backends and memory domains.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocError {
    /// Backend could not satisfy the request.
    #[error("out of memory")]
    OutOfMemory,
    /// The target memory domain would exceed its hard limit.
    #[error("memory domain budget exceeded")]
    BudgetExceeded,
    /// The supplied layout or size is invalid for the operation.
    #[error("invalid allocation layout")]
    InvalidLayout,
}
