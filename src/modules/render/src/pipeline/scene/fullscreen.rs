//! Fullscreen and multi-source pass state used by the forward post chain.
//!
//! Holds reflection-derived binding layouts, rotating descriptor slots and
//! lazy source views for blit, tonemap, FXAA, SSAO, TAA and bloom stages.

use super::*;

/// Three-source fullscreen shader state used by temporal AA: current color,
/// motion vectors, and history.
pub(super) struct TripleSourceBindingSlot {
    pub(super) set: BindingSetHandle,
}

pub(super) struct TripleSourceShaderState {
    pub(super) vertex_module: ShaderModuleHandle,
    pub(super) fragment_module: ShaderModuleHandle,
    pub(super) pipeline_layout: PipelineLayoutHandle,
    pub(super) binding_layout: BindingLayoutHandle,
    pub(super) textures: [(u32, u32); 3],
    pub(super) samplers: [(u32, u32); 3],
    pub(super) sampler_handles: [SamplerHandle; 3],
    pub(super) push_stages: ShaderStageFlags,
    pub(super) push_bytes: u32,
    pub(super) slots: Vec<TripleSourceBindingSlot>,
}

impl TripleSourceShaderState {
    pub(super) fn release_sets(&mut self, device: &Device) -> Result<(), RhiError> {
        for slot in self.slots.drain(..) {
            device.destroy_binding_set(slot.set)?;
        }
        Ok(())
    }

    pub(super) fn ensure_sets(&mut self, device: &Device) -> Result<(), RhiError> {
        if !self.slots.is_empty() {
            return Ok(());
        }
        let mut created = Vec::with_capacity(TAA_SLOTS);
        for _ in 0..TAA_SLOTS {
            match device.create_binding_set(self.binding_layout) {
                Ok(set) => created.push(TripleSourceBindingSlot { set }),
                Err(error) => {
                    for slot in created {
                        let _ = device.destroy_binding_set(slot.set);
                    }
                    return Err(error);
                }
            }
        }
        self.slots = created;
        Ok(())
    }

    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            if let Err(error) = device.destroy_binding_set(slot.set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for sampler in self.sampler_handles {
            if let Err(error) = device.destroy_sampler(sampler)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(super) fn write_source(
        &self,
        device: &Device,
        source: usize,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let writes = [
            BindingSetWrite::new(
                self.textures[source].0,
                self.textures[source].1,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                self.samplers[source].0,
                self.samplers[source].1,
                0,
                BindingResource::Sampler(self.sampler_handles[source]),
            ),
        ];
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct BlitBindingSlot {
    pub(super) set: BindingSetHandle,
    pub(super) bound_view: Option<TextureViewHandle>,
}

/// Fullscreen sampled-pass shader state: one sampled source texture, one
/// sampler and a reflection-resolved push-constant block.
pub(super) struct FullscreenShaderState {
    pub(super) vertex_module: ShaderModuleHandle,
    pub(super) fragment_module: ShaderModuleHandle,
    pub(super) pipeline_layout: PipelineLayoutHandle,
    pub(super) texture_group: u32,
    pub(super) texture_binding: u32,
    pub(super) sampler_group: u32,
    pub(super) sampler_binding: u32,
    pub(super) sampler: SamplerHandle,
    pub(super) push_stages: ShaderStageFlags,
    pub(super) push_bytes: u32,
    pub(super) slots: Vec<BlitBindingSlot>,
}

impl FullscreenShaderState {
    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        destroy_blit_slots(device, &self.slots, Some(self.sampler))
    }

    /// Point every rotated binding set at `view` and the pass sampler.
    pub(super) fn write_source(
        &self,
        device: &Device,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let writes = [
            BindingSetWrite::new(
                self.texture_group,
                self.texture_binding,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                self.sampler_group,
                self.sampler_binding,
                0,
                BindingResource::Sampler(self.sampler),
            ),
        ];
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct DualSourceBindingSlot {
    pub(super) set: BindingSetHandle,
}

/// Fullscreen sampled-pass shader state with two sampled sources, used by the
/// depth-aware SSAO blur. Each source keeps its own sampler: the raw AO source
/// is filtered linearly while the depth source is point-sampled so a blur tap
/// never interpolates across a depth discontinuity.
pub(super) struct DualSourceShaderState {
    pub(super) vertex_module: ShaderModuleHandle,
    pub(super) fragment_module: ShaderModuleHandle,
    pub(super) pipeline_layout: PipelineLayoutHandle,
    pub(super) textures: [(u32, u32); 2],
    pub(super) samplers: [(u32, u32); 2],
    pub(super) sampler_handles: [SamplerHandle; 2],
    pub(super) push_stages: ShaderStageFlags,
    pub(super) push_bytes: u32,
    pub(super) slots: Vec<DualSourceBindingSlot>,
}

impl DualSourceShaderState {
    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            if let Err(error) = device.destroy_binding_set(slot.set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for sampler in self.sampler_handles {
            if let Err(error) = device.destroy_sampler(sampler)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Point every rotated binding set of one source at `view` and its sampler.
    pub(super) fn write_source(
        &self,
        device: &Device,
        source: usize,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let writes = [
            BindingSetWrite::new(
                self.textures[source].0,
                self.textures[source].1,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                self.samplers[source].0,
                self.samplers[source].1,
                0,
                BindingResource::Sampler(self.sampler_handles[source]),
            ),
        ];
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
}

/// One fullscreen single-source stage of the bloom chain.
///
/// Each stage owns its shader state, lazily created source view and pipeline
/// for the current render pass. Sources are transient graph textures whose
/// handles only change after a resolution change, so rebinding happens outside
/// the steady-state frame path.
pub(super) struct FullscreenStage {
    pub(super) shader: Option<FullscreenShaderState>,
    pub(super) pass: Option<PassId>,
    pub(super) pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    pub(super) resource: Option<ResourceId>,
    pub(super) texture: Option<TextureHandle>,
    pub(super) view: Option<TextureViewHandle>,
}

impl FullscreenStage {
    pub(super) fn new() -> Self {
        Self {
            shader: None,
            pass: None,
            pipeline: None,
            resource: None,
            texture: None,
            view: None,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.pipeline = None;
        self.texture = None;
    }

    pub(super) fn set_source(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        if self.texture == Some(texture) && self.view.is_some() {
            return Ok(());
        }
        let view = create_sampled_source_view(device, texture)?;
        let Some(state) = self.shader.as_ref() else {
            device.destroy_texture_view(view)?;
            return Ok(());
        };
        if let Err(error) = state.write_source(device, view) {
            let _ = device.destroy_texture_view(view);
            return Err(error);
        }
        self.texture = Some(texture);
        if let Some(previous) = self.view.replace(view) {
            device.destroy_texture_view(previous)?;
        }
        Ok(())
    }

    pub(super) fn refresh(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if let Some(resource) = self.resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
        {
            self.set_source(device, texture)?;
        }
        Ok(())
    }

    /// Rebind the source descriptor to `placeholder` and drop the cached view
    /// so the sampled target can be destroyed.
    pub(super) fn release_source(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        if self.view.is_none() {
            return Ok(());
        }
        if let Some(state) = self.shader.as_ref() {
            state.write_source(device, placeholder)?;
        }
        self.texture = None;
        if let Some(view) = self.view.take() {
            device.destroy_texture_view(view)?;
        }
        Ok(())
    }

    pub(super) fn ensure_pipeline(
        &mut self,
        cache: &mut RenderPipelineCache,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("fullscreen stage has no shader".into()))?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = cache.graphics_pipeline(device, desc)?;
        self.pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    pub(super) fn record(
        &self,
        encoder: &RenderPassEncoder<'_>,
        pipeline: GraphicsPipelineHandle,
        slot_index: usize,
        area: Rect2D,
        push: &[u8],
    ) -> Result<(), RhiError> {
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("fullscreen stage has no shader".into()))?;
        encoder.set_graphics_pipeline(pipeline)?;
        encoder.bind_binding_set(state.texture_group, state.slots[slot_index].set, &[])?;
        if state.sampler_group != state.texture_group {
            encoder.bind_binding_set(state.sampler_group, state.slots[slot_index].set, &[])?;
        }
        encoder.push_constants(state.push_stages, 0, push)?;
        set_scene_viewport(encoder, area)?;
        encoder.draw(3, 1, 0, 0)
    }

    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        // Binding sets reference the source views, so release them first.
        if let Some(shader) = self.shader
            && let Err(error) = shader.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(view) = self.view
            && let Err(error) = device.destroy_texture_view(view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// One fullscreen dual-source stage (tent upsample or composite).
pub(super) struct DualSourceStage {
    pub(super) shader: Option<DualSourceShaderState>,
    pub(super) pass: Option<PassId>,
    pub(super) pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    pub(super) resources: [Option<ResourceId>; 2],
    pub(super) textures: [Option<TextureHandle>; 2],
    pub(super) views: [Option<TextureViewHandle>; 2],
}

impl DualSourceStage {
    pub(super) fn new() -> Self {
        Self {
            shader: None,
            pass: None,
            pipeline: None,
            resources: [None, None],
            textures: [None, None],
            views: [None, None],
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.pipeline = None;
        self.textures = [None, None];
    }

    pub(super) fn set_source(
        &mut self,
        device: &Device,
        index: usize,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        if self.textures[index] == Some(texture) && self.views[index].is_some() {
            return Ok(());
        }
        let view = create_sampled_source_view(device, texture)?;
        let Some(state) = self.shader.as_ref() else {
            device.destroy_texture_view(view)?;
            return Ok(());
        };
        if let Err(error) = state.write_source(device, index, view) {
            let _ = device.destroy_texture_view(view);
            return Err(error);
        }
        self.textures[index] = Some(texture);
        if let Some(previous) = self.views[index].replace(view) {
            device.destroy_texture_view(previous)?;
        }
        Ok(())
    }

    pub(super) fn refresh(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        for index in 0..2 {
            if let Some(resource) = self.resources[index]
                && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            {
                self.set_source(device, index, texture)?;
            }
        }
        Ok(())
    }

    /// Rebind each bound source descriptor to `placeholder` and drop the
    /// cached views so the sampled targets can be destroyed.
    pub(super) fn release_sources(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        for index in 0..2 {
            if self.views[index].is_none() {
                continue;
            }
            if let Some(state) = self.shader.as_ref() {
                state.write_source(device, index, placeholder)?;
            }
            self.textures[index] = None;
            if let Some(view) = self.views[index].take() {
                device.destroy_texture_view(view)?;
            }
        }
        Ok(())
    }

    pub(super) fn ensure_pipeline(
        &mut self,
        cache: &mut RenderPipelineCache,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("dual-source stage has no shader".into()))?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = cache.graphics_pipeline(device, desc)?;
        self.pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    pub(super) fn record(
        &self,
        encoder: &RenderPassEncoder<'_>,
        pipeline: GraphicsPipelineHandle,
        slot_index: usize,
        area: Rect2D,
        push: &[u8],
    ) -> Result<(), RhiError> {
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("dual-source stage has no shader".into()))?;
        encoder.set_graphics_pipeline(pipeline)?;
        let group = state.textures[0].0;
        encoder.bind_binding_set(group, state.slots[slot_index].set, &[])?;
        if state.textures[1].0 != group {
            encoder.bind_binding_set(state.textures[1].0, state.slots[slot_index].set, &[])?;
        }
        encoder.push_constants(state.push_stages, 0, push)?;
        set_scene_viewport(encoder, area)?;
        encoder.draw(3, 1, 0, 0)
    }

    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        if let Some(shader) = self.shader
            && let Err(error) = shader.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        for view in self.views.into_iter().flatten() {
            if let Err(error) = device.destroy_texture_view(view)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Reflection contract for a fullscreen pass with two sampled sources.
pub(super) struct DualSourcePassSpec {
    pub(super) label: &'static str,
    pub(super) sources: [(&'static str, &'static str); 2],
    pub(super) filters: [resonate_rhi::FilterMode; 2],
    pub(super) push_bytes: u32,
    pub(super) error: fn(String) -> SceneRendererError,
}

/// Reflection contract for a fullscreen sampled pass.
pub(super) struct FullscreenPassSpec {
    pub(super) label: &'static str,
    pub(super) texture_binding: &'static str,
    pub(super) sampler_binding: &'static str,
    /// Minimum push-constant bytes the shader must declare; `None` rejects any
    /// push constants.
    pub(super) push_bytes: Option<u32>,
    pub(super) sampler_filter: resonate_rhi::FilterMode,
    pub(super) error: fn(String) -> SceneRendererError,
}

pub(super) fn destroy_blit_slots(
    device: &Device,
    slots: &[BlitBindingSlot],
    sampler: Option<SamplerHandle>,
) -> Result<(), RhiError> {
    let mut first_error = None;
    for slot in slots {
        if let Err(error) = device.destroy_binding_set(slot.set)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    if let Some(sampler) = sampler
        && let Err(error) = device.destroy_sampler(sampler)
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Create a single-mip sampled view for a color or depth texture. The SSAO
/// passes sample prepass depth, which needs the depth aspect.
pub(super) fn create_sampled_source_view(
    device: &Device,
    texture: TextureHandle,
) -> Result<TextureViewHandle, RhiError> {
    let desc = device.texture_desc(texture)?;
    if desc.dimension != TextureDimension::D2 {
        return Err(RhiError::InvalidArgument(
            "SSAO sources must be 2D textures".to_string(),
        ));
    }
    device.create_texture_view(TextureViewDesc {
        texture,
        view_type: TextureViewType::D2,
        format: None,
        aspect: if desc.format.is_depth_stencil() {
            TextureAspect::Depth
        } else {
            TextureAspect::Color
        },
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    })
}

/// Bind one TAA sampled source, recreating its view only when the graph
/// texture handle changes.
#[allow(clippy::too_many_arguments)]
pub(super) fn set_taa_source(
    device: &Device,
    shader: Option<&TripleSourceShaderState>,
    source: usize,
    resource: Option<ResourceId>,
    resources: &crate::execution::RenderResources,
    texture_slot: &mut Option<TextureHandle>,
    view_slot: &mut Option<TextureViewHandle>,
) -> Result<(), RhiError> {
    let Some(resource) = resource else {
        return Ok(());
    };
    let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture()) else {
        return Ok(());
    };
    if *texture_slot == Some(texture) && view_slot.is_some() {
        return Ok(());
    }
    let view = create_sampled_source_view(device, texture)?;
    if let Some(shader) = shader
        && let Err(error) = shader.write_source(device, source, view)
    {
        let _ = device.destroy_texture_view(view);
        return Err(error);
    }
    *texture_slot = Some(texture);
    if let Some(previous) = view_slot.replace(view) {
        device.destroy_texture_view(previous)?;
    }
    Ok(())
}

/// Copy a `float4` into a little-endian push-constant buffer.
pub(super) fn write_vec4(bytes: &mut [u8], offset: usize, values: [f32; 4]) {
    for (index, value) in values.iter().enumerate() {
        let start = offset + index * 4;
        bytes[start..start + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Build the 64-byte bloom push block: `texel` then one parameter vector.
pub(super) fn bloom_push(size: u32, texel: [f32; 2], params0: [f32; 4]) -> Vec<u8> {
    let mut push = vec![0u8; size as usize];
    write_vec4(&mut push, 0, [texel[0], texel[1], 0.0, 0.0]);
    write_vec4(&mut push, 16, params0);
    push
}

/// Point every rotated binding set of a fullscreen pass at `texture` and drop
/// the previously sampled view. `None` leaves the current binding untouched.
#[allow(clippy::too_many_arguments)]
pub(super) fn set_fullscreen_source(
    device: &Device,
    shader: &mut Option<FullscreenShaderState>,
    bound_texture: &mut Option<TextureHandle>,
    bound_view: &mut Option<TextureViewHandle>,
    texture: Option<TextureHandle>,
    label: &str,
    allow_depth: bool,
    error: fn(String) -> SceneRendererError,
) -> Result<(), SceneRendererError> {
    let Some(texture) = texture else {
        return Ok(());
    };
    if *bound_texture == Some(texture) && bound_view.is_some() {
        return Ok(());
    }
    let texture_desc = device.texture_desc(texture)?;
    if texture_desc.dimension != resonate_rhi::TextureDimension::D2 {
        return Err(error(format!("{label} source must be a 2D texture")));
    }
    let is_depth = texture_desc.format.is_depth_stencil();
    if is_depth && !allow_depth {
        return Err(error(format!("{label} source must be a color texture")));
    }
    let new_view = device.create_texture_view(resonate_rhi::TextureViewDesc {
        texture,
        view_type: resonate_rhi::TextureViewType::D2,
        format: None,
        aspect: if is_depth {
            resonate_rhi::TextureAspect::Depth
        } else {
            resonate_rhi::TextureAspect::Color
        },
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    })?;
    let Some(state) = shader.as_mut() else {
        let _ = device.destroy_texture_view(new_view);
        return Err(error(format!("{label} source requires a {label} shader")));
    };
    let writes = [
        BindingSetWrite::new(
            state.texture_group,
            state.texture_binding,
            0,
            BindingResource::TextureView(new_view),
        ),
        BindingSetWrite::new(
            state.sampler_group,
            state.sampler_binding,
            0,
            BindingResource::Sampler(state.sampler),
        ),
    ];
    for slot in &mut state.slots {
        if let Err(cause) = device.update_binding_set(slot.set, &writes) {
            let _ = device.destroy_texture_view(new_view);
            return Err(cause.into());
        }
        slot.bound_view = Some(new_view);
    }
    let old_view = bound_view.replace(new_view);
    *bound_texture = Some(texture);
    if let Some(old_view) = old_view {
        device.destroy_texture_view(old_view)?;
    }
    Ok(())
}

/// Rebind a fullscreen pass source to `placeholder` and drop its cached view
/// so the sampled texture can be destroyed.
pub(super) fn release_fullscreen_source(
    device: &Device,
    shader: &Option<FullscreenShaderState>,
    bound_texture: &mut Option<TextureHandle>,
    bound_view: &mut Option<TextureViewHandle>,
    placeholder: TextureViewHandle,
) -> Result<(), RhiError> {
    if bound_view.is_none() {
        *bound_texture = None;
        return Ok(());
    }
    if let Some(state) = shader.as_ref() {
        state.write_source(device, placeholder)?;
    }
    *bound_texture = None;
    if let Some(view) = bound_view.take() {
        device.destroy_texture_view(view)?;
    }
    Ok(())
}
