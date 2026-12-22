//! Render module: graph planning, presentation control, and RHI execution.
//!
//! The module is split into directory modules so the graph IR/planner,
//! presentation chain, and execution driver can evolve independently while
//! sharing one crate boundary and internal types. The RHI contract remains in
//! the separate `resonate-rhi` crate.

mod binary;
pub mod execution;
pub mod extract;
pub mod frame_loop;
pub mod graph;
pub mod image;
pub mod material;
pub mod mesh;
pub mod pipeline;
pub mod pipeline_cache;
pub mod presentation;
pub mod shader;
pub mod texture;

/// Register all built-in render asset kinds and payload formats.
pub fn register_builtin_asset_types(
    kinds: &mut resonate_assets::AssetKindRegistry,
    formats: &mut resonate_assets::AssetFormatRegistry,
) -> Result<(), resonate_assets::AssetError> {
    shader::register_shader_kind(kinds)?;
    shader::register_shader_format(formats)?;
    material::register_material_kind(kinds)?;
    material::register_material_format(formats)?;
    mesh::register_mesh_kind(kinds)?;
    mesh::register_mesh_format(formats)?;
    image::register_png_kind(kinds)?;
    image::register_png_format(formats)?;
    texture::register_raw_texture_format(formats)?;
    Ok(())
}
