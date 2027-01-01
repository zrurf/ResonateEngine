//! Minimal ECS-backed scene DOM and `.rscene` document loading

mod component_codec;
mod document;
mod scene;
mod transform;

pub use component_codec::encode_scene_component;
pub use document::{SceneComponent, SceneDocument, SceneError, SceneNode, parse_scene_document};
pub use resonate_math::Transform;
pub use scene::{
    DocumentInfo, NodeMeta, Scene, SceneCommit, SceneComponents, child_of_parent_from_bytes,
    child_of_type_id, document_root_type_id, node_meta_type_id, node_order_type_id,
};
pub use transform::{local_transform_from_bytes, transform_type_id, world_transform_type_id};
