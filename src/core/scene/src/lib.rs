//! Minimal ECS-backed scene DOM and `.rscene` document loading

mod document;
mod scene;

pub use document::{SceneDocument, SceneError, SceneNode, parse_scene_document};
pub use scene::{
    DocumentInfo, NodeMeta, Scene, SceneCommit, SceneComponents, child_of_type_id,
    document_root_type_id, node_meta_type_id, node_order_type_id,
};
