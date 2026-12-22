//! Data-driven `.rmat` material definitions, cooked artifacts, CPU parameter
//! packing, runtime instances, and GPU parameter blocks.

mod artifact;
mod document;
mod gpu;
mod packing;
mod pipeline;
mod render_state;
mod runtime;
mod sampler;

use thiserror::Error;

pub use artifact::{
    CookedMaterial, MaterialPayloadDecoder, material_format_descriptor, material_kind_descriptor,
    register_material_format, register_material_kind,
};
pub use document::{
    MaterialBlendMode, MaterialCullMode, MaterialDefinition, MaterialParameter,
    MaterialParameterType, MaterialRenderState, MaterialShaderRef, MaterialValue,
    parse_material_str, parse_material_xml_file,
};
pub use gpu::{GpuMaterial, MaterialGpuError};
pub use packing::{
    MaterialResourceBinding, MaterialResourceValue, PackedMaterialParameters,
    pack_material_parameters,
};
pub use pipeline::{
    MaterialPipelineError, MaterialShaderPair, create_material_graphics_pipeline,
    create_material_graphics_pipeline_with_depth_compare,
};
pub use runtime::{
    MaterialInstance, MaterialPackCache, find_material_parameter_block, validate_material_contract,
};
pub use sampler::{
    MaterialAddressMode, MaterialBorderColor, MaterialCompareOp, MaterialFilterMode,
    MaterialSampler,
};

/// `.rasset` kind ID for cooked material payloads.
pub const COOKED_MATERIAL_KIND: &str = "resonate.material";
/// Current cooked material kind format version.
pub const COOKED_MATERIAL_FORMAT_VERSION: u32 = 1;

/// Errors from parsing, validating, cooking, or packing material definitions.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MaterialError {
    #[error("material XML error:\n{0}")]
    Xml(String),
    #[error("material validation error[{code}] at line {line}, column {column}: {message}")]
    Validation {
        line: u32,
        column: u32,
        code: String,
        message: String,
    },
    #[error("material artifact error: {0}")]
    Artifact(String),
    #[error("material parameter packing error[{code}]: {message}")]
    Packing { code: String, message: String },
    #[error("material contract error[{code}]: {message}")]
    Contract { code: String, message: String },
    #[error("material instance error[{code}]: {message}")]
    Instance { code: String, message: String },
    #[error("material render state error[{code}]: {message}")]
    RenderState { code: String, message: String },
    #[error("GPU material error[{code}]: {message}")]
    Gpu { code: String, message: String },
    #[error("material I/O error at '{path}': {message}")]
    Io { path: String, message: String },
}
