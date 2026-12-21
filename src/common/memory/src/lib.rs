//! Engine memory system
//!
//! Provides the allocator backend contract, memory domains with budgets and
//! counters, scoped arenas, and checked allocation diagnostics. Forbidden
//! cross-domain or double frees are reported with a panic in checked builds
//! (`debug_assertions` or the `checked` feature) and are undefined behavior in
//! release builds per the unsafe API contract.

mod arena;
mod backend;
mod domain;
mod error;
#[cfg(feature = "mimalloc")]
mod mimalloc_backend;

pub use arena::{Arena, ArenaCheckpoint};
pub use backend::{
    AllocatorBackend, BackendCapabilities, BackendStats, SystemBackend, normalize_layout,
};
pub use domain::{DomainConfig, DomainCountersSnapshot, MemoryDomain, MemorySystem};
pub use error::AllocError;
#[cfg(feature = "mimalloc")]
pub use mimalloc_backend::MimallocBackend;
