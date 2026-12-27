//! Raw cooked mesh kind (`resonate.mesh.raw`).
//!
//! Source `.mesh.json` documents are cooked into a compact, deterministic raw
//! vertex/index payload and wrapped in the shared `.rasset` container. The
//! payload layout is owned by this module; the outer container supplies kind
//! identity, kind version, length, and BLAKE3 integrity.

mod artifact;
mod slab;

pub use slab::{
    MESH_SLAB_INITIAL_INDEX_CAPACITY, MESH_SLAB_INITIAL_VERTEX_CAPACITY, MeshSlab,
    MeshSlabAllocation, MeshSlabError, MeshSlabUpload,
};

pub use artifact::{
    COOKED_MESH_FORMAT, COOKED_MESH_FORMAT_VERSION, COOKED_MESH_KIND, COOKED_MESH_PAYLOAD_MAGIC,
    RawMesh, RawMeshError, RawMeshPayloadDecoder, RawVertex, mesh_format_descriptor,
    mesh_kind_descriptor, parse_raw_mesh_json, register_mesh_format, register_mesh_kind,
};
