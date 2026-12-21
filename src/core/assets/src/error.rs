use thiserror::Error;

use crate::{AssetId, ContentHash};

/// Errors from content hashing, volumes, and chunk reads.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AssetError {
    #[error("invalid content hash '{0}'")]
    InvalidHash(String),
    #[error("invalid content locator '{0}'")]
    InvalidLocator(String),
    #[error("invalid asset URI '{0}': {1}")]
    InvalidAssetUri(String, String),
    #[error("invalid asset GUID '{0}'")]
    InvalidAssetGuid(String),
    #[error("content locator not found: {0}")]
    NotFound(String),
    #[error("content range out of bounds: offset {offset}, length {length}, size {size}")]
    OutOfBounds { offset: u64, length: u64, size: u64 },
    #[error("I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("chunk hash mismatch: expected {expected}, got {actual}")]
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    #[error("catalog conflict for asset {asset_id} at layer priority {priority}")]
    CatalogConflict { asset_id: AssetId, priority: i32 },
    #[error("asset load was cancelled")]
    Cancelled,
    #[error("asset load task failed: {0}")]
    LoadTaskFailed(String),
    #[error("strong dependency {dependency} of asset {parent} is missing")]
    MissingDependency {
        parent: AssetId,
        dependency: AssetId,
    },
    #[error("asset dependency cycle detected at {0}")]
    DependencyCycle(AssetId),
    #[error("invalid content pack: {0}")]
    InvalidPack(String),
    #[error("catalog compatibility rejected: {0}")]
    CatalogIncompatible(String),
    #[error("catalog generation {proposed} must be greater than current generation {current}")]
    CatalogGenerationNotMonotonic { current: u64, proposed: u64 },
    #[error("unknown asset kind {0}")]
    UnknownKind(u64),
    #[error("unsupported format version {actual} for asset kind {kind} (expected {expected})")]
    UnsupportedFormatVersion {
        kind: u64,
        expected: u32,
        actual: u32,
    },
    #[error("invalid asset kind registration: {0}")]
    InvalidAssetKind(String),
}
