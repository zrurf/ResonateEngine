use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetKindDescriptor, AssetKindRegistry,
    CookedPayloadDecoder, DecodedPayload, decode_rasset, encode_rasset,
};
use resonate_rhi::{
    BindingDesc, BindingLayoutDesc, BindingLayoutHandle, BindingType, PipelineLayoutDesc,
    PushConstantRange, ShaderModuleDesc, ShaderStage, ShaderStageFlags,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::binary::{Reader, Writer};

/// Semantic asset kind ID for cooked Slang shaders.
pub const COOKED_SHADER_KIND: &str = "resonate.shader";
/// Payload format ID for cooked Slang shaders.
pub const COOKED_SHADER_FORMAT: &str = "resonate.shader";
/// Current cooked shader payload format version.
pub const COOKED_SHADER_FORMAT_VERSION: u32 = 1;

/// Payload decoder for the `resonate.shader` format.
#[derive(Debug, Clone, Copy, Default)]
pub struct ShaderPayloadDecoder;

impl CookedPayloadDecoder for ShaderPayloadDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        CookedShader::from_payload(payload)
            .map(|shader| Box::new(shader) as DecodedPayload)
            .map_err(|error| AssetError::InvalidCookedPayload {
                format_id: COOKED_SHADER_FORMAT.to_string(),
                message: error.to_string(),
            })
    }
}

/// Semantic kind descriptor for `resonate.shader`.
pub fn shader_kind_descriptor() -> AssetKindDescriptor {
    AssetKindDescriptor::new(COOKED_SHADER_KIND, COOKED_SHADER_FORMAT_VERSION)
        .with_format(COOKED_SHADER_FORMAT)
}

/// Register the `resonate.shader` semantic kind.
pub fn register_shader_kind(registry: &mut AssetKindRegistry) -> Result<(), AssetError> {
    registry.register_builtin(shader_kind_descriptor())
}

/// Payload format descriptor for `resonate.shader`.
pub fn shader_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        COOKED_SHADER_FORMAT,
        COOKED_SHADER_FORMAT_VERSION,
        Arc::new(ShaderPayloadDecoder),
    )
    .with_extension("rasset")
    .with_canonical_extension("rasset")
}

/// Register the `resonate.shader` payload format.
pub fn register_shader_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(shader_format_descriptor())
}

/// Backend target recorded in cooked shader artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShaderTarget {
    #[serde(rename = "vulkan-spirv")]
    VulkanSpirv,
}

impl ShaderTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VulkanSpirv => "vulkan-spirv",
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::VulkanSpirv => 0,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::VulkanSpirv),
            _ => None,
        }
    }
}

/// Serializable shader stage kind used by cooked artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderStageKind {
    Vertex,
    Fragment,
    Compute,
}

impl ShaderStageKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vertex => "vertex",
            Self::Fragment => "fragment",
            Self::Compute => "compute",
        }
    }

    pub fn parse(value: &str) -> Result<Self, ShaderArtifactError> {
        match value.to_ascii_lowercase().as_str() {
            "vertex" | "vs" => Ok(Self::Vertex),
            "fragment" | "ps" | "pixel" => Ok(Self::Fragment),
            "compute" | "cs" => Ok(Self::Compute),
            _ => Err(ShaderArtifactError::InvalidStage(value.to_string())),
        }
    }

    pub const fn rhi_stage(self) -> ShaderStage {
        match self {
            Self::Vertex => ShaderStage::Vertex,
            Self::Fragment => ShaderStage::Fragment,
            Self::Compute => ShaderStage::Compute,
        }
    }

    pub const fn flags(self) -> ShaderStageFlags {
        ShaderStageFlags::from_stage(self.rhi_stage())
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Vertex => 0,
            Self::Fragment => 1,
            Self::Compute => 2,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Vertex),
            1 => Some(Self::Fragment),
            2 => Some(Self::Compute),
            _ => None,
        }
    }
}

impl From<ShaderStage> for ShaderStageKind {
    fn from(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::Vertex,
            ShaderStage::Fragment => Self::Fragment,
            ShaderStage::Compute => Self::Compute,
        }
    }
}

/// Serializable descriptor binding class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingKindArtifact {
    UniformBuffer,
    StorageBuffer,
    SampledTexture,
    StorageTexture,
    Sampler,
    CombinedImageSampler,
    InputAttachment,
}

impl From<BindingKindArtifact> for BindingType {
    fn from(kind: BindingKindArtifact) -> Self {
        match kind {
            BindingKindArtifact::UniformBuffer => Self::UniformBuffer,
            BindingKindArtifact::StorageBuffer => Self::StorageBuffer,
            BindingKindArtifact::SampledTexture => Self::SampledTexture,
            BindingKindArtifact::StorageTexture => Self::StorageTexture,
            BindingKindArtifact::Sampler => Self::Sampler,
            BindingKindArtifact::CombinedImageSampler => Self::CombinedImageSampler,
            BindingKindArtifact::InputAttachment => Self::InputAttachment,
        }
    }
}

impl From<BindingType> for BindingKindArtifact {
    fn from(kind: BindingType) -> Self {
        match kind {
            BindingType::UniformBuffer => Self::UniformBuffer,
            BindingType::StorageBuffer => Self::StorageBuffer,
            BindingType::SampledTexture => Self::SampledTexture,
            BindingType::StorageTexture => Self::StorageTexture,
            BindingType::Sampler => Self::Sampler,
            BindingType::CombinedImageSampler => Self::CombinedImageSampler,
            BindingType::InputAttachment => Self::InputAttachment,
        }
    }
}

impl BindingKindArtifact {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::UniformBuffer => 0,
            Self::StorageBuffer => 1,
            Self::SampledTexture => 2,
            Self::StorageTexture => 3,
            Self::Sampler => 4,
            Self::CombinedImageSampler => 5,
            Self::InputAttachment => 6,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::UniformBuffer),
            1 => Some(Self::StorageBuffer),
            2 => Some(Self::SampledTexture),
            3 => Some(Self::StorageTexture),
            4 => Some(Self::Sampler),
            5 => Some(Self::CombinedImageSampler),
            6 => Some(Self::InputAttachment),
            _ => None,
        }
    }
}

fn default_binding_count() -> u32 {
    1
}

/// One reflected physical binding in an RHI binding layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingArtifact {
    pub group: u32,
    pub binding: u32,
    pub kind: BindingKindArtifact,
    #[serde(default)]
    pub stages: Vec<ShaderStageKind>,
    #[serde(default = "default_binding_count")]
    pub count: u32,
    #[serde(default)]
    pub dynamic_offset: bool,
    #[serde(default)]
    pub partially_bound: bool,
    #[serde(default)]
    pub name: String,
}

impl BindingArtifact {
    pub fn to_rhi_desc(&self) -> BindingDesc {
        let stages = self
            .stages
            .iter()
            .fold(ShaderStageFlags::NONE, |flags, stage| flags | stage.flags());
        BindingDesc::new(self.group, self.binding, self.kind.into(), stages)
            .with_count(self.count)
            .with_dynamic_offset(self.dynamic_offset)
            .with_partially_bound(self.partially_bound)
    }
}

/// Reflected push constant range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushConstantArtifact {
    #[serde(default)]
    pub stages: Vec<ShaderStageKind>,
    pub offset: u32,
    pub size: u32,
}

impl PushConstantArtifact {
    pub fn to_rhi_range(&self) -> PushConstantRange {
        PushConstantRange {
            stages: self
                .stages
                .iter()
                .fold(ShaderStageFlags::NONE, |flags, stage| flags | stage.flags()),
            offset: self.offset,
            size: self.size,
        }
    }
}

/// One field inside a reflected `ParameterBlock<T>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterFieldArtifact {
    pub name: String,
    pub slang_type: String,
    #[serde(default)]
    pub offset: Option<u32>,
    #[serde(default)]
    pub size: Option<u32>,
    #[serde(default)]
    pub binding: Option<u32>,
    #[serde(default)]
    pub kind: Option<BindingKindArtifact>,
}

/// CPU/GPU layout metadata for one reflected parameter block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterBlockArtifact {
    pub name: String,
    pub group: u32,
    pub size_bytes: u32,
    pub alignment: u32,
    #[serde(default)]
    pub fields: Vec<ParameterFieldArtifact>,
}

impl ParameterBlockArtifact {
    pub fn field(&self, name: &str) -> Option<&ParameterFieldArtifact> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// Complete reflected layout for one cooked shader entry point.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShaderLayoutArtifact {
    #[serde(default)]
    pub bindings: Vec<BindingArtifact>,
    #[serde(default)]
    pub push_constants: Vec<PushConstantArtifact>,
    #[serde(default)]
    pub parameter_blocks: Vec<ParameterBlockArtifact>,
}

impl ShaderLayoutArtifact {
    pub fn to_rhi_binding_layout(&self) -> BindingLayoutDesc {
        BindingLayoutDesc {
            bindings: self
                .bindings
                .iter()
                .map(BindingArtifact::to_rhi_desc)
                .collect(),
        }
    }

    pub fn to_rhi_push_constant_ranges(&self) -> Vec<PushConstantRange> {
        self.push_constants
            .iter()
            .map(PushConstantArtifact::to_rhi_range)
            .collect()
    }

    pub fn to_rhi_pipeline_layout(
        &self,
        binding_layout: BindingLayoutHandle,
    ) -> PipelineLayoutDesc {
        let mut layout = PipelineLayoutDesc::new(binding_layout);
        layout.push_constant_ranges = self.to_rhi_push_constant_ranges();
        layout
    }

    /// Union of shader stages from every push-constant range overlapping
    /// `[offset, offset + size)`. This is the stage mask callers must pass to
    /// `push_constants` so overlapping pipeline ranges stay valid on Vulkan.
    pub fn push_constant_stages(&self, offset: u32, size: u32) -> ShaderStageFlags {
        let end = offset.saturating_add(size);
        self.push_constants
            .iter()
            .filter(|range| {
                let range_end = range.offset.saturating_add(range.size);
                offset < range_end && range.offset < end
            })
            .flat_map(|range| range.stages.iter())
            .fold(ShaderStageFlags::NONE, |flags, stage| flags | stage.flags())
    }

    pub fn parameter_block(&self, name: &str) -> Option<&ParameterBlockArtifact> {
        self.parameter_blocks
            .iter()
            .find(|block| block.name == name)
    }

    /// Locate the uniform buffer binding auto-generated for a reflected
    /// `ParameterBlock`.
    pub fn parameter_block_uniform_binding(
        &self,
        block: &ParameterBlockArtifact,
    ) -> Option<&BindingArtifact> {
        let expected_name = format!("{}.uniform", block.name);
        self.bindings
            .iter()
            .find(|binding| {
                binding.group == block.group
                    && binding.kind == BindingKindArtifact::UniformBuffer
                    && binding.name == expected_name
            })
            .or_else(|| {
                let mut candidates = self.bindings.iter().filter(|binding| {
                    binding.group == block.group
                        && binding.kind == BindingKindArtifact::UniformBuffer
                });
                let first = candidates.next()?;
                candidates.next().is_none().then_some(first)
            })
    }

    /// Merge layouts from multiple entry points (for example vertex +
    /// fragment) into one union layout for a pipeline layout.
    pub fn merge(layouts: &[&Self]) -> Result<Self, ShaderArtifactError> {
        let mut bindings: BTreeMap<(u32, u32), BindingArtifact> = BTreeMap::new();
        let mut push_constants: BTreeMap<(u32, u32), PushConstantArtifact> = BTreeMap::new();
        let mut parameter_blocks: BTreeMap<(u32, String), ParameterBlockArtifact> = BTreeMap::new();
        for layout in layouts {
            for binding in &layout.bindings {
                let key = (binding.group, binding.binding);
                if let Some(existing) = bindings.get_mut(&key) {
                    if existing.kind != binding.kind
                        || existing.count != binding.count
                        || existing.dynamic_offset != binding.dynamic_offset
                        || existing.partially_bound != binding.partially_bound
                    {
                        return Err(ShaderArtifactError::LayoutMismatch(format!(
                            "binding ({}, {}) differs between entry points",
                            binding.group, binding.binding
                        )));
                    }
                    for stage in &binding.stages {
                        if !existing.stages.contains(stage) {
                            existing.stages.push(*stage);
                        }
                    }
                    existing.stages.sort();
                } else {
                    let mut binding = binding.clone();
                    binding.stages.sort();
                    binding.stages.dedup();
                    bindings.insert(key, binding);
                }
            }
            for range in &layout.push_constants {
                let key = (range.offset, range.size);
                if let Some(existing) = push_constants.get_mut(&key) {
                    for stage in &range.stages {
                        if !existing.stages.contains(stage) {
                            existing.stages.push(*stage);
                        }
                    }
                    existing.stages.sort();
                } else {
                    let mut range = range.clone();
                    range.stages.sort();
                    range.stages.dedup();
                    push_constants.insert(key, range);
                }
            }
            for block in &layout.parameter_blocks {
                let key = (block.group, block.name.clone());
                if let Some(existing) = parameter_blocks.get(&key) {
                    if existing != block {
                        return Err(ShaderArtifactError::LayoutMismatch(format!(
                            "parameter block '{}' in group {} differs between entry points",
                            block.name, block.group
                        )));
                    }
                } else {
                    parameter_blocks.insert(key, block.clone());
                }
            }
        }
        let merged = Self {
            bindings: bindings.into_values().collect(),
            push_constants: push_constants.into_values().collect(),
            parameter_blocks: parameter_blocks.into_values().collect(),
        };
        merged.validate()?;
        Ok(merged)
    }

    pub fn validate(&self) -> Result<(), ShaderArtifactError> {
        let mut seen = BTreeMap::new();
        for binding in &self.bindings {
            if binding.group >= 4 {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "binding '{}' uses group {} outside the four physical groups",
                    binding.name, binding.group
                )));
            }
            if binding.count == 0 {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "binding ({}, {}) has zero count",
                    binding.group, binding.binding
                )));
            }
            if binding.stages.is_empty() {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "binding ({}, {}) has no shader stages",
                    binding.group, binding.binding
                )));
            }
            if binding.dynamic_offset
                && (binding.count != 1
                    || !matches!(
                        binding.kind,
                        BindingKindArtifact::UniformBuffer | BindingKindArtifact::StorageBuffer
                    ))
            {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "binding ({}, {}) has invalid dynamic offset declaration",
                    binding.group, binding.binding
                )));
            }
            if seen
                .insert((binding.group, binding.binding), binding.name.as_str())
                .is_some()
            {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "duplicate binding ({}, {})",
                    binding.group, binding.binding
                )));
            }
        }
        for range in &self.push_constants {
            if range.size == 0 {
                return Err(ShaderArtifactError::InvalidLayout(
                    "push constant range must not be empty".to_string(),
                ));
            }
            if range.stages.is_empty() {
                return Err(ShaderArtifactError::InvalidLayout(
                    "push constant range has no shader stages".to_string(),
                ));
            }
            let end = range.offset.checked_add(range.size).ok_or_else(|| {
                ShaderArtifactError::InvalidLayout("push constant range overflows u32".to_string())
            })?;
            if end > 128 {
                return Err(ShaderArtifactError::InvalidLayout(format!(
                    "push constant range exceeds the 128-byte engine budget: [{}, {end})",
                    range.offset
                )));
            }
        }
        for (index, range) in self.push_constants.iter().enumerate() {
            let end = range.offset.saturating_add(range.size);
            for other in &self.push_constants[index + 1..] {
                let other_end = other.offset.saturating_add(other.size);
                if range.offset < other_end && other.offset < end {
                    return Err(ShaderArtifactError::InvalidLayout(format!(
                        "push constant ranges [{}, {end}) and [{}, {other_end}) overlap",
                        range.offset, other.offset
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Deterministic cooked shader artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookedShader {
    pub format_version: u32,
    pub module: String,
    pub entry_point: String,
    pub stage: ShaderStageKind,
    pub target: ShaderTarget,
    pub toolchain: String,
    pub source_hash: [u8; 32],
    #[serde(default)]
    pub workgroup_size: Option<[u32; 3]>,
    pub spirv_words: Vec<u32>,
    pub layout: ShaderLayoutArtifact,
}

impl CookedShader {
    pub fn validate(&self) -> Result<(), ShaderArtifactError> {
        if self.format_version != COOKED_SHADER_FORMAT_VERSION {
            return Err(ShaderArtifactError::InvalidFormat(format!(
                "unsupported shader artifact format version {}",
                self.format_version
            )));
        }
        if self.module.is_empty() || self.entry_point.is_empty() {
            return Err(ShaderArtifactError::InvalidFormat(
                "shader module and entry point must not be empty".to_string(),
            ));
        }
        if self.spirv_words.len() < 5 || self.spirv_words[0] != 0x0723_0203 {
            return Err(ShaderArtifactError::InvalidFormat(
                "SPIR-V payload is missing a valid header".to_string(),
            ));
        }
        if self.stage == ShaderStageKind::Compute && self.workgroup_size.is_none() {
            return Err(ShaderArtifactError::InvalidFormat(
                "compute shader artifact is missing a workgroup size".to_string(),
            ));
        }
        self.layout.validate()
    }

    pub fn spirv_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.spirv_words.len() * 4);
        for word in &self.spirv_words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    pub fn to_rhi_shader_module_desc(&self) -> Result<ShaderModuleDesc, ShaderArtifactError> {
        self.validate()?;
        let desc = ShaderModuleDesc::new(
            self.entry_point.clone(),
            self.stage.rhi_stage(),
            self.spirv_bytes(),
        );
        Ok(match self.workgroup_size {
            Some(size) => desc.with_workgroup_size(size),
            None => desc,
        })
    }

    /// Encode only the kind-owned payload; the shared `.rasset` shell is added
    /// by [`Self::to_bytes`] or the Builder cook pipeline.
    pub fn to_payload(&self) -> Result<Vec<u8>, ShaderArtifactError> {
        self.validate()?;
        let word_count = u32::try_from(self.spirv_words.len()).map_err(|_| {
            ShaderArtifactError::InvalidFormat("SPIR-V word count exceeds u32".to_string())
        })?;
        let mut writer = Writer::new();
        writer.string(&self.module);
        writer.string(&self.entry_point);
        writer.u8(self.stage.code());
        writer.u8(self.target.code());
        writer.string(&self.toolchain);
        writer.bytes(&self.source_hash);
        match self.workgroup_size {
            Some(size) => {
                writer.bool(true);
                writer.u32(size[0]);
                writer.u32(size[1]);
                writer.u32(size[2]);
            }
            None => writer.bool(false),
        }
        writer.u32(word_count);
        for word in &self.spirv_words {
            writer.u32(*word);
        }
        encode_layout(&mut writer, &self.layout);
        Ok(writer.finish())
    }

    /// Encode a cooked shader into the shared `.rasset` container.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ShaderArtifactError> {
        let payload = self.to_payload()?;
        encode_rasset(COOKED_SHADER_KIND, COOKED_SHADER_FORMAT_VERSION, &payload)
            .map_err(|error| ShaderArtifactError::Serialize(error.to_string()))
    }

    /// Decode a `resonate.shader` payload without an outer container.
    pub fn from_payload(payload: &[u8]) -> Result<Self, ShaderArtifactError> {
        let mut reader = Reader::new(payload);
        let module = reader.string().map_err(decode_error)?;
        let entry_point = reader.string().map_err(decode_error)?;
        let stage = decode_stage(reader.u8().map_err(decode_error)?)?;
        let target = decode_target(reader.u8().map_err(decode_error)?)?;
        let toolchain = reader.string().map_err(decode_error)?;
        let mut source_hash = [0u8; 32];
        source_hash.copy_from_slice(reader.bytes(32).map_err(decode_error)?);
        let workgroup_size = if reader.bool().map_err(decode_error)? {
            Some([
                reader.u32().map_err(decode_error)?,
                reader.u32().map_err(decode_error)?,
                reader.u32().map_err(decode_error)?,
            ])
        } else {
            None
        };
        let word_count = reader.count().map_err(decode_error)?;
        let mut spirv_words = Vec::new();
        for _ in 0..word_count {
            spirv_words.push(reader.u32().map_err(decode_error)?);
        }
        let layout = decode_layout(&mut reader)?;
        reader.finish().map_err(decode_error)?;
        let shader = Self {
            format_version: COOKED_SHADER_FORMAT_VERSION,
            module,
            entry_point,
            stage,
            target,
            toolchain,
            source_hash,
            workgroup_size,
            spirv_words,
            layout,
        };
        shader.validate()?;
        Ok(shader)
    }

    /// Decode a `.rasset` file carrying the `resonate.shader` payload format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ShaderArtifactError> {
        let view = decode_rasset(bytes).map_err(asset_error)?;
        if view.format_id != COOKED_SHADER_FORMAT {
            return Err(ShaderArtifactError::Deserialize(format!(
                "expected asset format '{COOKED_SHADER_FORMAT}', found '{}'",
                view.format_id
            )));
        }
        if view.format_version != COOKED_SHADER_FORMAT_VERSION {
            return Err(ShaderArtifactError::InvalidFormat(format!(
                "unsupported shader format version {} (expected {COOKED_SHADER_FORMAT_VERSION})",
                view.format_version
            )));
        }
        Self::from_payload(view.payload)
    }

    pub fn content_hash(&self) -> Result<String, ShaderArtifactError> {
        let bytes = self.to_bytes()?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), ShaderArtifactError> {
        let bytes = self.to_bytes()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| ShaderArtifactError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        }
        fs::write(path, bytes).map_err(|error| ShaderArtifactError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }

    pub fn read_from_path(path: &Path) -> Result<Self, ShaderArtifactError> {
        let bytes = fs::read(path).map_err(|error| ShaderArtifactError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::from_bytes(&bytes)
    }
}

fn encode_layout(writer: &mut Writer, layout: &ShaderLayoutArtifact) {
    writer.u32(layout.bindings.len() as u32);
    for binding in &layout.bindings {
        writer.u32(binding.group);
        writer.u32(binding.binding);
        writer.u8(binding.kind.code());
        writer.u32(stages_to_mask(&binding.stages));
        writer.u32(binding.count);
        let flags = u8::from(binding.dynamic_offset) | (u8::from(binding.partially_bound) << 1);
        writer.u8(flags);
        writer.string(&binding.name);
    }
    writer.u32(layout.push_constants.len() as u32);
    for range in &layout.push_constants {
        writer.u32(stages_to_mask(&range.stages));
        writer.u32(range.offset);
        writer.u32(range.size);
    }
    writer.u32(layout.parameter_blocks.len() as u32);
    for block in &layout.parameter_blocks {
        writer.string(&block.name);
        writer.u32(block.group);
        writer.u32(block.size_bytes);
        writer.u32(block.alignment);
        writer.u32(block.fields.len() as u32);
        for field in &block.fields {
            writer.string(&field.name);
            writer.string(&field.slang_type);
            let mut flags = 0u8;
            if field.offset.is_some() {
                flags |= 1;
            }
            if field.size.is_some() {
                flags |= 2;
            }
            if field.binding.is_some() {
                flags |= 4;
            }
            if field.kind.is_some() {
                flags |= 8;
            }
            writer.u8(flags);
            if let Some(offset) = field.offset {
                writer.u32(offset);
            }
            if let Some(size) = field.size {
                writer.u32(size);
            }
            if let Some(binding) = field.binding {
                writer.u32(binding);
            }
            if let Some(kind) = field.kind {
                writer.u8(kind.code());
            }
        }
    }
}

fn decode_layout(reader: &mut Reader<'_>) -> Result<ShaderLayoutArtifact, ShaderArtifactError> {
    let binding_count = reader.count().map_err(decode_error)?;
    let mut bindings = Vec::new();
    for _ in 0..binding_count {
        let group = reader.u32().map_err(decode_error)?;
        let binding = reader.u32().map_err(decode_error)?;
        let kind = decode_binding_kind(reader.u8().map_err(decode_error)?)?;
        let stages = decode_stages(reader.u32().map_err(decode_error)?)?;
        let count = reader.u32().map_err(decode_error)?;
        let flags = reader.u8().map_err(decode_error)?;
        if flags & !0x03 != 0 {
            return Err(decode_error(format!("unknown binding flags 0x{flags:02x}")));
        }
        let name = reader.string().map_err(decode_error)?;
        bindings.push(BindingArtifact {
            group,
            binding,
            kind,
            stages,
            count,
            dynamic_offset: flags & 1 != 0,
            partially_bound: flags & 2 != 0,
            name,
        });
    }
    let push_count = reader.count().map_err(decode_error)?;
    let mut push_constants = Vec::new();
    for _ in 0..push_count {
        let stages = decode_stages(reader.u32().map_err(decode_error)?)?;
        let offset = reader.u32().map_err(decode_error)?;
        let size = reader.u32().map_err(decode_error)?;
        push_constants.push(PushConstantArtifact {
            stages,
            offset,
            size,
        });
    }
    let block_count = reader.count().map_err(decode_error)?;
    let mut parameter_blocks = Vec::new();
    for _ in 0..block_count {
        let name = reader.string().map_err(decode_error)?;
        let group = reader.u32().map_err(decode_error)?;
        let size_bytes = reader.u32().map_err(decode_error)?;
        let alignment = reader.u32().map_err(decode_error)?;
        let field_count = reader.count().map_err(decode_error)?;
        let mut fields = Vec::new();
        for _ in 0..field_count {
            let name = reader.string().map_err(decode_error)?;
            let slang_type = reader.string().map_err(decode_error)?;
            let flags = reader.u8().map_err(decode_error)?;
            if flags & !0x0f != 0 {
                return Err(decode_error(format!(
                    "unknown parameter field flags 0x{flags:02x}"
                )));
            }
            let offset = if flags & 1 != 0 {
                Some(reader.u32().map_err(decode_error)?)
            } else {
                None
            };
            let size = if flags & 2 != 0 {
                Some(reader.u32().map_err(decode_error)?)
            } else {
                None
            };
            let binding = if flags & 4 != 0 {
                Some(reader.u32().map_err(decode_error)?)
            } else {
                None
            };
            let kind = if flags & 8 != 0 {
                Some(decode_binding_kind(reader.u8().map_err(decode_error)?)?)
            } else {
                None
            };
            fields.push(ParameterFieldArtifact {
                name,
                slang_type,
                offset,
                size,
                binding,
                kind,
            });
        }
        parameter_blocks.push(ParameterBlockArtifact {
            name,
            group,
            size_bytes,
            alignment,
            fields,
        });
    }
    Ok(ShaderLayoutArtifact {
        bindings,
        push_constants,
        parameter_blocks,
    })
}

fn stages_to_mask(stages: &[ShaderStageKind]) -> u32 {
    stages
        .iter()
        .fold(0u32, |mask, stage| mask | (1u32 << stage.code()))
}

fn decode_stages(mask: u32) -> Result<Vec<ShaderStageKind>, ShaderArtifactError> {
    if mask & !0x07 != 0 {
        return Err(decode_error(format!(
            "unknown shader stage mask 0x{mask:08x}"
        )));
    }
    Ok([
        ShaderStageKind::Vertex,
        ShaderStageKind::Fragment,
        ShaderStageKind::Compute,
    ]
    .into_iter()
    .filter(|stage| mask & (1u32 << stage.code()) != 0)
    .collect())
}

fn decode_stage(code: u8) -> Result<ShaderStageKind, ShaderArtifactError> {
    ShaderStageKind::from_code(code)
        .ok_or_else(|| decode_error(format!("unknown shader stage code {code}")))
}

fn decode_target(code: u8) -> Result<ShaderTarget, ShaderArtifactError> {
    ShaderTarget::from_code(code)
        .ok_or_else(|| decode_error(format!("unknown shader target code {code}")))
}

fn decode_binding_kind(code: u8) -> Result<BindingKindArtifact, ShaderArtifactError> {
    BindingKindArtifact::from_code(code)
        .ok_or_else(|| decode_error(format!("unknown binding kind code {code}")))
}

fn decode_error(message: String) -> ShaderArtifactError {
    ShaderArtifactError::InvalidFormat(format!("decode: {message}"))
}

fn asset_error(error: AssetError) -> ShaderArtifactError {
    ShaderArtifactError::Deserialize(error.to_string())
}

/// Errors from shader artifact serialization, validation, or merging.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShaderArtifactError {
    #[error("shader artifact I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("shader artifact serialization failed: {0}")]
    Serialize(String),
    #[error("shader artifact deserialization failed: {0}")]
    Deserialize(String),
    #[error("invalid shader artifact format: {0}")]
    InvalidFormat(String),
    #[error("invalid shader layout: {0}")]
    InvalidLayout(String),
    #[error("shader layouts cannot be merged: {0}")]
    LayoutMismatch(String),
    #[error("invalid shader stage '{0}'")]
    InvalidStage(String),
}
