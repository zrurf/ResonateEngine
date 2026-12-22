use resonate_rhi::{
    ColorTargetState, CompareOp, Device, DynamicState, GraphicsPipelineDesc,
    GraphicsPipelineHandle, RenderPassHandle, RhiError, VertexBufferLayout,
};
use thiserror::Error;

use crate::pipeline_cache::RenderPipelineCache;
use crate::shader::{CookedShader, ShaderArtifactError, ShaderLayoutArtifact, ShaderStageKind};

use super::{MaterialDefinition, MaterialError, validate_material_contract};

/// Errors from material-backed graphics pipeline creation.
#[derive(Debug, Error)]
pub enum MaterialPipelineError {
    #[error(transparent)]
    Shader(#[from] ShaderArtifactError),
    #[error(transparent)]
    Material(#[from] MaterialError),
    #[error(transparent)]
    Rhi(#[from] RhiError),
    #[error("invalid material shader pair: {0}")]
    InvalidShader(String),
}

/// Cooked vertex + fragment shader pair and their merged pipeline layout.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialShaderPair {
    pub vertex: CookedShader,
    pub fragment: CookedShader,
    pub layout: ShaderLayoutArtifact,
}

impl MaterialShaderPair {
    pub fn new(
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<Self, MaterialPipelineError> {
        if vertex.stage != ShaderStageKind::Vertex {
            return Err(MaterialPipelineError::InvalidShader(format!(
                "expected vertex shader, found {:?}",
                vertex.stage
            )));
        }
        if fragment.stage != ShaderStageKind::Fragment {
            return Err(MaterialPipelineError::InvalidShader(format!(
                "expected fragment shader, found {:?}",
                fragment.stage
            )));
        }
        let layout = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        Ok(Self {
            vertex,
            fragment,
            layout,
        })
    }
}

/// Create a graphics pipeline from a material shader pair, applying the
/// material's fixed-function render state and validating its parameter
/// contract against the merged shader layout.
pub fn create_material_graphics_pipeline(
    cache: &mut RenderPipelineCache,
    device: &Device,
    shaders: &MaterialShaderPair,
    material: &MaterialDefinition,
    render_pass: RenderPassHandle,
    vertex_buffers: Vec<VertexBufferLayout>,
    dynamic_states: Vec<DynamicState>,
) -> Result<GraphicsPipelineHandle, MaterialPipelineError> {
    create_material_graphics_pipeline_with_depth_compare(
        cache,
        device,
        shaders,
        material,
        render_pass,
        vertex_buffers,
        dynamic_states,
        None,
    )
}

/// Create a material graphics pipeline with an optional depth-compare override.
/// Used by depth-prepass pipelines so the forward pass accepts the depth values
/// already written by the prepass (`GreaterOrEqual`).
#[allow(clippy::too_many_arguments)]
pub fn create_material_graphics_pipeline_with_depth_compare(
    cache: &mut RenderPipelineCache,
    device: &Device,
    shaders: &MaterialShaderPair,
    material: &MaterialDefinition,
    render_pass: RenderPassHandle,
    vertex_buffers: Vec<VertexBufferLayout>,
    dynamic_states: Vec<DynamicState>,
    depth_compare_override: Option<CompareOp>,
) -> Result<GraphicsPipelineHandle, MaterialPipelineError> {
    validate_material_contract(material, &shaders.layout)?;
    let render_pass_desc = device.render_pass_desc(render_pass)?;
    let mut depth_stencil = material
        .render_state
        .rhi_depth_stencil(render_pass_desc.depth_stencil.is_some())?;
    if let (Some(depth_stencil), Some(compare)) = (&mut depth_stencil, depth_compare_override) {
        depth_stencil.depth_compare = compare;
    }
    let blend = material.render_state.rhi_blend_state();
    let binding_layout = cache.binding_layout(device, shaders.layout.to_rhi_binding_layout())?;
    let pipeline_layout = cache.pipeline_layout(
        device,
        shaders.layout.to_rhi_pipeline_layout(binding_layout),
    )?;
    let vertex_shader = cache.shader_module(device, shaders.vertex.to_rhi_shader_module_desc()?)?;
    let fragment_shader =
        cache.shader_module(device, shaders.fragment.to_rhi_shader_module_desc()?)?;
    let mut desc = GraphicsPipelineDesc::new(pipeline_layout, vertex_shader, render_pass);
    desc.fragment_shader = Some(fragment_shader);
    desc.vertex_buffers = vertex_buffers;
    desc.color_targets = render_pass_desc
        .color_attachments
        .iter()
        .map(|attachment| ColorTargetState {
            format: attachment.format,
            blend,
            write_mask: Default::default(),
        })
        .collect();
    desc.rasterization.cull_mode = material.render_state.rhi_cull_mode();
    desc.depth_stencil = depth_stencil;
    desc.dynamic_states = dynamic_states;
    Ok(cache.graphics_pipeline(device, desc)?)
}
