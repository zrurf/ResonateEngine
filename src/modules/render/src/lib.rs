//! Render module: graph planning, presentation control, and RHI execution.
//!
//! The module is split into directory modules so the graph IR/planner,
//! presentation chain, and execution driver can evolve independently while
//! sharing one crate boundary and internal types. The RHI contract remains in
//! the separate `resonate-rhi` crate.

pub mod execution;
pub mod frame_loop;
pub mod graph;
pub mod pipeline_cache;
pub mod presentation;
