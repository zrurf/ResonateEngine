//! RenderExtract ECS components, frame packet, and extraction system.
//!
//! RenderExtract runs in the ECS `Phase::RenderExtract` phase and turns scene
//! components into an immutable [`RenderFramePacket`] consumed by the render
//! thread. Components carry only data and asset IDs; no GPU handles are stored
//! on the ECS side.

mod components;
mod packet;
mod system;

pub use components::{
    CAMERA_FLAG_DISABLED, CameraComponent, DirectionalLightComponent, MESH_INSTANCE_CAST_SHADOW,
    MESH_INSTANCE_DYNAMIC, MESH_INSTANCE_VISIBLE, MeshInstanceComponent, PointLightComponent,
    RenderExtractComponents, camera_type_id, directional_light_type_id, mesh_instance_type_id,
    point_light_type_id, register_render_extract_components,
};
pub use packet::{
    RenderExtractRequest, RenderExtractStats, RenderFramePacket, RenderItem, RenderLight,
    RenderView, apply_view_jitter, extract_frame, halton, halton_jitter, jittered_point_uv,
    motion_vector_uv, projected_uv,
};
pub use system::{RenderExtractError, RenderExtractor};
