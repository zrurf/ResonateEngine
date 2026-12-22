//! Offline Slang shader compilation, reflection, and cooked shader artifacts.
//!
//! Slang is invoked only through the external `slangc` executable; the Slang
//! compiler library is never linked into the runtime. Compilation produces a
//! deterministic cooked artifact containing SPIR-V words, reflection-derived
//! binding layout metadata, and CPU parameter-block layouts.

mod artifact;
mod compiler;
mod layout;
mod prelude;

pub use artifact::{
    BindingArtifact, BindingKindArtifact, COOKED_SHADER_FORMAT, COOKED_SHADER_FORMAT_VERSION,
    COOKED_SHADER_KIND, CookedShader, ParameterBlockArtifact, ParameterFieldArtifact,
    PushConstantArtifact, ShaderArtifactError, ShaderLayoutArtifact, ShaderPayloadDecoder,
    ShaderStageKind, ShaderTarget, register_shader_format, register_shader_kind,
    shader_format_descriptor, shader_kind_descriptor,
};
pub use compiler::{ShaderCompileError, SlangCompileRequest, SlangCompiler};
pub use layout::{ShaderLayoutError, parse_slang_reflection, parse_workgroup_size};
pub use prelude::{CORE_PRELUDE_FILE_NAME, vulkan_core_prelude, write_vulkan_core_prelude};
