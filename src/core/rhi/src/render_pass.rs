//! Texture views, render passes, framebuffers, and attachment validation.

use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{CommandListHandle, FramebufferHandle, RenderPassHandle, TextureViewHandle};
use crate::state::{DeviceState, FramebufferResource, RenderPassResource, TextureViewResource};
use crate::sync::{TextureLayout, array_layer_count};
use crate::types::{
    AttachmentLoadOp, ClearColorValue, DepthStencilAttachmentDesc, DeviceCaps,
    FramebufferAttachment, FramebufferDesc, RenderPassBeginInfo, RenderPassDesc, TextureAspect,
    TextureDesc, TextureDimension, TextureFormat, TextureUsage, TextureViewDesc, TextureViewType,
};

impl Device {
    pub fn create_texture_view(
        &self,
        desc: TextureViewDesc,
    ) -> Result<TextureViewHandle, RhiError> {
        let mut state = self.lock_state();
        let texture = state
            .textures
            .get(desc.texture)
            .ok_or(RhiError::InvalidHandle("texture"))?
            .desc
            .clone();
        let format = validate_texture_view_desc(&desc, &texture)?;
        let handle = state.texture_views.insert(TextureViewResource {
            desc: desc.clone(),
            format,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_texture_view(handle, &desc, format)
        {
            state.texture_views.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_texture_view(&self, handle: TextureViewHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state
            .framebuffers
            .values()
            .any(|framebuffer| framebuffer_references_view(&framebuffer.desc, handle))
            || state.binding_sets.values().any(|set| {
                set.writes
                    .values()
                    .any(|resource| resource.references_view(handle))
            })
        {
            return Err(RhiError::ResourceInUse(
                "texture view is still referenced by a framebuffer or binding set",
            ));
        }
        if state.texture_views.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("texture view"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_texture_view(handle)?;
        }
        state
            .texture_views
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("texture view"))
    }

    pub fn texture_view_desc(
        &self,
        handle: TextureViewHandle,
    ) -> Result<TextureViewDesc, RhiError> {
        let state = self.lock_state();
        state
            .texture_views
            .get(handle)
            .map(|view| view.desc.clone())
            .ok_or(RhiError::InvalidHandle("texture view"))
    }

    pub fn create_render_pass(&self, desc: RenderPassDesc) -> Result<RenderPassHandle, RhiError> {
        let caps = self.caps();
        validate_render_pass_desc(&caps, &desc)?;
        let mut state = self.lock_state();
        let handle = state
            .render_passes
            .insert(RenderPassResource { desc: desc.clone() });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_render_pass(handle, &desc)
        {
            state.render_passes.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_render_pass(&self, handle: RenderPassHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state
            .framebuffers
            .values()
            .any(|framebuffer| framebuffer.desc.render_pass == handle)
            || state
                .graphics_pipelines
                .values()
                .any(|pipeline| pipeline.desc.render_pass == handle)
        {
            return Err(RhiError::ResourceInUse(
                "render pass is still referenced by a framebuffer or graphics pipeline",
            ));
        }
        if state.render_passes.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("render pass"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_render_pass(handle)?;
        }
        state
            .render_passes
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("render pass"))
    }

    pub fn render_pass_desc(&self, handle: RenderPassHandle) -> Result<RenderPassDesc, RhiError> {
        let state = self.lock_state();
        state
            .render_passes
            .get(handle)
            .map(|pass| pass.desc.clone())
            .ok_or(RhiError::InvalidHandle("render pass"))
    }

    pub fn create_framebuffer(&self, desc: FramebufferDesc) -> Result<FramebufferHandle, RhiError> {
        let mut state = self.lock_state();
        let caps = self.caps();
        validate_framebuffer_desc(&caps, &state, &desc)?;
        let handle = state
            .framebuffers
            .insert(FramebufferResource { desc: desc.clone() });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_framebuffer(handle, &desc)
        {
            state.framebuffers.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_framebuffer(&self, handle: FramebufferHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state.framebuffers.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("framebuffer"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_framebuffer(handle)?;
        }
        state
            .framebuffers
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("framebuffer"))
    }

    pub fn framebuffer_desc(&self, handle: FramebufferHandle) -> Result<FramebufferDesc, RhiError> {
        let state = self.lock_state();
        state
            .framebuffers
            .get(handle)
            .map(|framebuffer| framebuffer.desc.clone())
            .ok_or(RhiError::InvalidHandle("framebuffer"))
    }
}

fn validate_texture_view_desc(
    desc: &TextureViewDesc,
    texture: &TextureDesc,
) -> Result<TextureFormat, RhiError> {
    if desc.mip_level_count == 0 {
        return Err(RhiError::InvalidArgument(
            "texture view mip level count must be greater than zero".to_string(),
        ));
    }
    let mip_end = desc
        .base_mip_level
        .checked_add(desc.mip_level_count)
        .ok_or_else(|| {
            RhiError::InvalidArgument("texture view mip range overflows u32".to_string())
        })?;
    if mip_end > texture.mip_levels {
        return Err(RhiError::InvalidArgument(format!(
            "texture view mip range [{}, {}) exceeds {} mip levels",
            desc.base_mip_level, mip_end, texture.mip_levels
        )));
    }
    if desc.array_layer_count == 0 {
        return Err(RhiError::InvalidArgument(
            "texture view array layer count must be greater than zero".to_string(),
        ));
    }
    if texture.dimension == TextureDimension::D3 {
        if desc.base_array_layer != 0 || desc.array_layer_count != 1 {
            return Err(RhiError::InvalidArgument(
                "3D texture views must cover one layer at base layer zero".to_string(),
            ));
        }
    } else {
        let layer_end = desc
            .base_array_layer
            .checked_add(desc.array_layer_count)
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "texture view array layer range overflows u32".to_string(),
                )
            })?;
        if layer_end > texture.depth_or_layers {
            return Err(RhiError::InvalidArgument(format!(
                "texture view array layer range [{}, {}) exceeds {} layers",
                desc.base_array_layer, layer_end, texture.depth_or_layers
            )));
        }
    }

    match desc.view_type {
        TextureViewType::D1 => {
            if texture.dimension != TextureDimension::D1 || desc.array_layer_count != 1 {
                return Err(RhiError::InvalidArgument(
                    "1D texture view requires a 1D texture and one array layer".to_string(),
                ));
            }
        }
        TextureViewType::D2 => {
            if texture.dimension != TextureDimension::D2 || desc.array_layer_count != 1 {
                return Err(RhiError::InvalidArgument(
                    "2D texture view requires a 2D texture and one array layer".to_string(),
                ));
            }
        }
        TextureViewType::D2Array => {
            if texture.dimension != TextureDimension::D2 {
                return Err(RhiError::InvalidArgument(
                    "2D array texture view requires a 2D texture".to_string(),
                ));
            }
        }
        TextureViewType::D3 => {
            if texture.dimension != TextureDimension::D3 {
                return Err(RhiError::InvalidArgument(
                    "3D texture view requires a 3D texture".to_string(),
                ));
            }
        }
        TextureViewType::Cube => {
            if texture.dimension != TextureDimension::D2
                || desc.array_layer_count != 6
                || !desc.base_array_layer.is_multiple_of(6)
            {
                return Err(RhiError::InvalidArgument(
                    "cube texture view requires six aligned layers on a 2D texture".to_string(),
                ));
            }
        }
        TextureViewType::CubeArray => {
            if texture.dimension != TextureDimension::D2
                || !desc.array_layer_count.is_multiple_of(6)
                || !desc.base_array_layer.is_multiple_of(6)
            {
                return Err(RhiError::InvalidArgument(
                    "cube array texture view requires a multiple of six aligned layers on a 2D texture"
                        .to_string(),
                ));
            }
        }
    }

    let format = desc.format.unwrap_or(texture.format);
    if desc.format.is_some()
        && format != texture.format
        && (format.bytes_per_pixel() != texture.format.bytes_per_pixel()
            || format.is_depth_stencil() != texture.format.is_depth_stencil())
    {
        return Err(RhiError::InvalidArgument(format!(
            "texture view format {format:?} is not compatible with texture format {:?}",
            texture.format
        )));
    }

    let depth_format = format.is_depth_stencil();
    match desc.aspect {
        TextureAspect::Color => {
            if depth_format {
                return Err(RhiError::InvalidArgument(
                    "depth/stencil texture view cannot select the color aspect".to_string(),
                ));
            }
        }
        TextureAspect::Depth => {
            if !depth_format {
                return Err(RhiError::InvalidArgument(
                    "depth aspect requires a depth/stencil format".to_string(),
                ));
            }
        }
        TextureAspect::Stencil => {
            if !format.has_stencil() {
                return Err(RhiError::InvalidArgument(
                    "stencil aspect requires a format with a stencil component".to_string(),
                ));
            }
        }
        TextureAspect::DepthStencil => {
            if !format.has_stencil() {
                return Err(RhiError::InvalidArgument(
                    "depth/stencil aspect requires a format with both depth and stencil"
                        .to_string(),
                ));
            }
        }
    }
    Ok(format)
}

fn validate_render_pass_desc(caps: &DeviceCaps, desc: &RenderPassDesc) -> Result<(), RhiError> {
    if desc.color_attachments.is_empty()
        && desc.depth_stencil.is_none()
        && desc.input_attachments.is_empty()
    {
        return Err(RhiError::InvalidArgument(
            "render pass must declare at least one attachment".to_string(),
        ));
    }
    if desc.color_attachments.len() > caps.limits.max_color_attachments as usize {
        return Err(RhiError::InvalidArgument(format!(
            "render pass declares {} color attachments; device limit is {}",
            desc.color_attachments.len(),
            caps.limits.max_color_attachments
        )));
    }
    let mut expected_samples = None;
    for (index, attachment) in desc.color_attachments.iter().enumerate() {
        if attachment.format.is_depth_stencil() {
            return Err(RhiError::InvalidArgument(format!(
                "color attachment {index} uses depth/stencil format {:?}",
                attachment.format
            )));
        }
        validate_attachment_sample_count(attachment.sample_count, "color attachment")?;
        if let Some(expected) = expected_samples {
            if attachment.sample_count != expected {
                return Err(RhiError::InvalidArgument(
                    "all render pass attachments must use the same sample count".to_string(),
                ));
            }
        } else {
            expected_samples = Some(attachment.sample_count);
        }
    }
    if let Some(depth) = &desc.depth_stencil {
        validate_depth_attachment_desc(depth, expected_samples)?;
    }
    for (index, attachment) in desc.input_attachments.iter().enumerate() {
        if attachment.format.is_depth_stencil() {
            return Err(RhiError::InvalidArgument(format!(
                "input attachment {index} uses depth/stencil format {:?}",
                attachment.format
            )));
        }
        validate_attachment_sample_count(attachment.sample_count, "input attachment")?;
        if let Some(expected) = expected_samples {
            if attachment.sample_count != expected {
                return Err(RhiError::InvalidArgument(
                    "all render pass attachments must use the same sample count".to_string(),
                ));
            }
        } else {
            expected_samples = Some(attachment.sample_count);
        }
    }
    validate_subpass_desc(desc)
}

fn validate_subpass_desc(desc: &RenderPassDesc) -> Result<(), RhiError> {
    if desc.subpass_count == 0 {
        return Err(RhiError::InvalidArgument(
            "render pass subpass count must be at least one".to_string(),
        ));
    }
    if desc.subpass_count > 1024 {
        return Err(RhiError::InvalidArgument(format!(
            "render pass subpass count {} exceeds the validation limit 1024",
            desc.subpass_count
        )));
    }
    let color_count = desc.color_attachments.len();
    let depth_index = desc.depth_stencil.is_some().then_some(color_count);
    let input_start = color_count + usize::from(desc.depth_stencil.is_some());
    let attachment_count = input_start + desc.input_attachments.len();
    const KNOWN_ACCESS_BITS: u32 = (1 << 13) - 1;
    for (index, dependency) in desc.subpass_dependencies.iter().enumerate() {
        for endpoint in [dependency.src_subpass, dependency.dst_subpass] {
            if let crate::types::SubpassDependencyEndpoint::Subpass(subpass) = endpoint
                && subpass >= desc.subpass_count
            {
                return Err(RhiError::InvalidArgument(format!(
                    "subpass dependency {index} references subpass {subpass}, but render pass has {} subpasses",
                    desc.subpass_count
                )));
            }
        }
        for (label, stage) in [
            ("source", dependency.src_stage),
            ("destination", dependency.dst_stage),
        ] {
            if stage.bits() & !crate::sync::PipelineStage::ALL_COMMANDS.bits() != 0 {
                return Err(RhiError::InvalidArgument(format!(
                    "subpass dependency {index} {label} stage mask contains unknown bits"
                )));
            }
        }
        if dependency.src_stage.is_empty() {
            return Err(RhiError::InvalidArgument(format!(
                "subpass dependency {index} must declare a source stage"
            )));
        }
        if dependency.dst_stage.is_empty() {
            return Err(RhiError::InvalidArgument(format!(
                "subpass dependency {index} must declare a destination stage"
            )));
        }
        if dependency.src_access.bits() & !KNOWN_ACCESS_BITS != 0
            || dependency.dst_access.bits() & !KNOWN_ACCESS_BITS != 0
        {
            return Err(RhiError::InvalidArgument(format!(
                "subpass dependency {index} access mask contains unknown bits"
            )));
        }
        if let Some(region) = dependency.region {
            let attachment = region.attachment as usize;
            if attachment >= attachment_count {
                return Err(RhiError::InvalidArgument(format!(
                    "subpass dependency {index} region attachment {attachment} exceeds attachment count {attachment_count}"
                )));
            }
            let expected_aspect_ok = if attachment < color_count || attachment >= input_start {
                region.aspect == TextureAspect::Color
            } else if depth_index == Some(attachment) {
                matches!(
                    region.aspect,
                    TextureAspect::Depth | TextureAspect::DepthStencil
                )
            } else {
                false
            };
            if !expected_aspect_ok {
                return Err(RhiError::InvalidArgument(format!(
                    "subpass dependency {index} region aspect {:?} does not match attachment {attachment}",
                    region.aspect
                )));
            }
        }
    }
    Ok(())
}

fn validate_depth_attachment_desc(
    desc: &DepthStencilAttachmentDesc,
    expected_samples: Option<u8>,
) -> Result<(), RhiError> {
    if !desc.format.is_depth_stencil() {
        return Err(RhiError::InvalidArgument(format!(
            "depth/stencil attachment uses non-depth format {:?}",
            desc.format
        )));
    }
    validate_attachment_sample_count(desc.sample_count, "depth/stencil attachment")?;
    if let Some(expected) = expected_samples
        && desc.sample_count != expected
    {
        return Err(RhiError::InvalidArgument(
            "all render pass attachments must use the same sample count".to_string(),
        ));
    }
    if !desc.format.has_stencil()
        && (desc.stencil_load_op.is_some() || desc.stencil_store_op.is_some())
    {
        return Err(RhiError::InvalidArgument(
            "stencil load/store operations require a format with stencil".to_string(),
        ));
    }
    Ok(())
}

fn validate_attachment_sample_count(sample_count: u8, label: &str) -> Result<(), RhiError> {
    if !matches!(sample_count, 1 | 2 | 4 | 8) {
        return Err(RhiError::InvalidArgument(format!(
            "unsupported {label} sample count {sample_count}"
        )));
    }
    Ok(())
}

pub(crate) fn validate_render_pass_attachment_layouts(
    state: &DeviceState,
    list: CommandListHandle,
    framebuffer: FramebufferHandle,
) -> Result<(), RhiError> {
    let framebuffer = state
        .framebuffers
        .get(framebuffer)
        .ok_or(RhiError::InvalidHandle("framebuffer"))?;
    for attachment in &framebuffer.desc.color_attachments {
        validate_attachment_view_layout(
            state,
            list,
            attachment.view,
            TextureLayout::ColorAttachmentOptimal,
        )?;
        if let Some(resolve) = attachment.resolve_view {
            validate_attachment_view_layout(
                state,
                list,
                resolve,
                TextureLayout::ColorAttachmentOptimal,
            )?;
        }
    }
    if let Some(depth) = &framebuffer.desc.depth_stencil {
        validate_attachment_view_layout(
            state,
            list,
            depth.view,
            TextureLayout::DepthStencilAttachmentOptimal,
        )?;
        if let Some(resolve) = depth.resolve_view {
            validate_attachment_view_layout(
                state,
                list,
                resolve,
                TextureLayout::DepthStencilAttachmentOptimal,
            )?;
        }
    }
    for attachment in &framebuffer.desc.input_attachments {
        validate_attachment_view_layout(
            state,
            list,
            attachment.view,
            TextureLayout::ShaderReadOnlyOptimal,
        )?;
    }
    Ok(())
}

fn validate_attachment_view_layout(
    state: &DeviceState,
    list: CommandListHandle,
    view: TextureViewHandle,
    expected: TextureLayout,
) -> Result<(), RhiError> {
    let view_desc = &state
        .texture_views
        .get(view)
        .ok_or(RhiError::InvalidHandle("texture view"))?
        .desc;
    let texture = state
        .textures
        .get(view_desc.texture)
        .ok_or(RhiError::InvalidHandle("texture"))?;
    let simulated = state
        .command_lists
        .get(list)
        .and_then(|command_list| command_list.simulated_layouts.get(&view_desc.texture));
    let layouts = simulated.unwrap_or(&texture.layouts);
    let layers = array_layer_count(&texture.desc);
    for mip_offset in 0..view_desc.mip_level_count {
        let mip = view_desc.base_mip_level + mip_offset;
        for layer_offset in 0..view_desc.array_layer_count {
            let layer = view_desc.base_array_layer + layer_offset;
            let index = mip as usize * layers as usize + layer as usize;
            let current = layouts[index];
            if current != expected {
                return Err(RhiError::InvalidResourceState(format!(
                    "render pass attachment view {view:?} expected layout {expected:?} for mip {mip} layer {layer}, but current layout is {current:?}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_framebuffer_desc(
    caps: &DeviceCaps,
    state: &DeviceState,
    desc: &FramebufferDesc,
) -> Result<(), RhiError> {
    let render_pass = state
        .render_passes
        .get(desc.render_pass)
        .ok_or(RhiError::InvalidHandle("render pass"))?
        .desc
        .clone();
    if desc.width == 0 || desc.height == 0 || desc.layers == 0 {
        return Err(RhiError::InvalidArgument(
            "framebuffer width, height, and layers must be greater than zero".to_string(),
        ));
    }
    if desc.layers > caps.limits.max_texture_array_layers {
        return Err(RhiError::InvalidArgument(format!(
            "framebuffer layer count {} exceeds device limit {}",
            desc.layers, caps.limits.max_texture_array_layers
        )));
    }
    if desc.color_attachments.len() != render_pass.color_attachments.len() {
        return Err(RhiError::InvalidArgument(format!(
            "framebuffer has {} color attachments but render pass expects {}",
            desc.color_attachments.len(),
            render_pass.color_attachments.len()
        )));
    }
    if desc.depth_stencil.is_some() != render_pass.depth_stencil.is_some() {
        return Err(RhiError::InvalidArgument(
            "framebuffer depth/stencil attachment presence does not match render pass".to_string(),
        ));
    }
    if desc.input_attachments.len() != render_pass.input_attachments.len() {
        return Err(RhiError::InvalidArgument(format!(
            "framebuffer has {} input attachments but render pass expects {}",
            desc.input_attachments.len(),
            render_pass.input_attachments.len()
        )));
    }
    for (index, (attachment, expected)) in desc
        .color_attachments
        .iter()
        .zip(render_pass.color_attachments.iter())
        .enumerate()
    {
        validate_framebuffer_attachment(
            state,
            attachment,
            expected.format,
            expected.sample_count,
            FramebufferAttachmentKind::Color,
            desc.width,
            desc.height,
            desc.layers,
            true,
        )
        .map_err(|error| attachment_error(index, "color", error))?;
    }
    if let (Some(attachment), Some(expected)) = (&desc.depth_stencil, &render_pass.depth_stencil) {
        validate_framebuffer_attachment(
            state,
            attachment,
            expected.format,
            expected.sample_count,
            FramebufferAttachmentKind::DepthStencil,
            desc.width,
            desc.height,
            desc.layers,
            false,
        )
        .map_err(|error| attachment_error(0, "depth/stencil", error))?;
    }
    for (index, (attachment, expected)) in desc
        .input_attachments
        .iter()
        .zip(render_pass.input_attachments.iter())
        .enumerate()
    {
        validate_framebuffer_attachment(
            state,
            attachment,
            expected.format,
            expected.sample_count,
            FramebufferAttachmentKind::Input,
            desc.width,
            desc.height,
            desc.layers,
            false,
        )
        .map_err(|error| attachment_error(index, "input", error))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FramebufferAttachmentKind {
    Color,
    DepthStencil,
    Input,
}

fn attachment_error(index: usize, kind: &str, error: RhiError) -> RhiError {
    match error {
        RhiError::InvalidArgument(message) => {
            RhiError::InvalidArgument(format!("{kind} attachment {index}: {message}"))
        }
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_framebuffer_attachment(
    state: &DeviceState,
    attachment: &FramebufferAttachment,
    expected_format: TextureFormat,
    expected_sample_count: u8,
    kind: FramebufferAttachmentKind,
    width: u32,
    height: u32,
    layers: u32,
    allow_resolve: bool,
) -> Result<(), RhiError> {
    let (view_desc, format, texture_desc) = view_resource(state, attachment.view)?;
    if format != expected_format {
        return Err(RhiError::InvalidArgument(format!(
            "attachment view format {format:?} does not match render pass format {expected_format:?}"
        )));
    }
    if texture_desc.sample_count != expected_sample_count {
        return Err(RhiError::InvalidArgument(format!(
            "attachment texture sample count {} does not match render pass sample count {expected_sample_count}",
            texture_desc.sample_count
        )));
    }
    let required_usage = match kind {
        FramebufferAttachmentKind::Color => TextureUsage::COLOR_ATTACHMENT,
        FramebufferAttachmentKind::DepthStencil => TextureUsage::DEPTH_STENCIL_ATTACHMENT,
        FramebufferAttachmentKind::Input => TextureUsage::INPUT_ATTACHMENT,
    };
    if !texture_desc.usage.contains(required_usage) {
        return Err(RhiError::InvalidArgument(format!(
            "attachment texture is missing {required_usage:?} usage"
        )));
    }
    if view_desc.mip_level_count != 1 {
        return Err(RhiError::InvalidArgument(
            "attachment views must cover exactly one mip level".to_string(),
        ));
    }
    if !matches!(
        view_desc.view_type,
        TextureViewType::D2 | TextureViewType::D2Array
    ) {
        return Err(RhiError::InvalidArgument(
            "2D render pass attachments require a D2 or D2Array texture view".to_string(),
        ));
    }
    match kind {
        FramebufferAttachmentKind::Color | FramebufferAttachmentKind::Input => {
            if view_desc.aspect != TextureAspect::Color {
                return Err(RhiError::InvalidArgument(
                    "color or input attachment view must select the color aspect".to_string(),
                ));
            }
        }
        FramebufferAttachmentKind::DepthStencil => {
            if matches!(
                view_desc.aspect,
                TextureAspect::Color | TextureAspect::Stencil
            ) {
                return Err(RhiError::InvalidArgument(
                    "depth/stencil attachment view must select the depth or combined aspect"
                        .to_string(),
                ));
            }
        }
    }
    let mip_width = (texture_desc.width >> view_desc.base_mip_level).max(1);
    let mip_height = (texture_desc.height >> view_desc.base_mip_level).max(1);
    if width > mip_width || height > mip_height {
        return Err(RhiError::InvalidArgument(format!(
            "attachment extent {width}x{height} exceeds view mip extent {mip_width}x{mip_height}"
        )));
    }
    if layers > view_desc.array_layer_count {
        return Err(RhiError::InvalidArgument(format!(
            "attachment layer count {layers} exceeds view layer count {}",
            view_desc.array_layer_count
        )));
    }
    if let Some(resolve) = attachment.resolve_view {
        if !allow_resolve {
            return Err(RhiError::InvalidArgument(
                "depth/stencil resolve attachments are not supported".to_string(),
            ));
        }
        if expected_sample_count <= 1 {
            return Err(RhiError::InvalidArgument(
                "resolve target requires a multisampled attachment".to_string(),
            ));
        }
        if resolve == attachment.view {
            return Err(RhiError::InvalidArgument(
                "resolve target must differ from the attachment view".to_string(),
            ));
        }
        let (resolve_desc, resolve_format, resolve_texture) = view_resource(state, resolve)?;
        if resolve_format != expected_format {
            return Err(RhiError::InvalidArgument(format!(
                "resolve view format {resolve_format:?} does not match render pass format {expected_format:?}"
            )));
        }
        if resolve_texture.sample_count != 1 {
            return Err(RhiError::InvalidArgument(
                "resolve target texture must have sample count 1".to_string(),
            ));
        }
        if resolve_desc.aspect != TextureAspect::Color {
            return Err(RhiError::InvalidArgument(
                "resolve target view must select the color aspect".to_string(),
            ));
        }
        if !resolve_texture
            .usage
            .contains(TextureUsage::COLOR_ATTACHMENT)
        {
            return Err(RhiError::InvalidArgument(
                "resolve target texture is missing COLOR_ATTACHMENT usage".to_string(),
            ));
        }
        if resolve_desc.mip_level_count != 1 {
            return Err(RhiError::InvalidArgument(
                "resolve target views must cover exactly one mip level".to_string(),
            ));
        }
        if !matches!(
            resolve_desc.view_type,
            TextureViewType::D2 | TextureViewType::D2Array
        ) {
            return Err(RhiError::InvalidArgument(
                "resolve target view must be D2 or D2Array".to_string(),
            ));
        }
        let resolve_width = (resolve_texture.width >> resolve_desc.base_mip_level).max(1);
        let resolve_height = (resolve_texture.height >> resolve_desc.base_mip_level).max(1);
        if width > resolve_width || height > resolve_height {
            return Err(RhiError::InvalidArgument(format!(
                "resolve extent {width}x{height} exceeds resolve view extent {resolve_width}x{resolve_height}"
            )));
        }
        if layers > resolve_desc.array_layer_count {
            return Err(RhiError::InvalidArgument(format!(
                "resolve layer count {layers} exceeds resolve view layer count {}",
                resolve_desc.array_layer_count
            )));
        }
    }
    Ok(())
}

fn view_resource(
    state: &DeviceState,
    handle: TextureViewHandle,
) -> Result<(TextureViewDesc, TextureFormat, TextureDesc), RhiError> {
    let view = state
        .texture_views
        .get(handle)
        .ok_or(RhiError::InvalidHandle("texture view"))?;
    let texture = state
        .textures
        .get(view.desc.texture)
        .ok_or(RhiError::InvalidHandle("texture"))?;
    Ok((view.desc.clone(), view.format, texture.desc.clone()))
}

fn framebuffer_references_view(desc: &FramebufferDesc, view: TextureViewHandle) -> bool {
    desc.color_attachments
        .iter()
        .any(|attachment| attachment.view == view || attachment.resolve_view == Some(view))
        || desc.depth_stencil.is_some_and(|attachment| {
            attachment.view == view || attachment.resolve_view == Some(view)
        })
        || desc
            .input_attachments
            .iter()
            .any(|attachment| attachment.view == view || attachment.resolve_view == Some(view))
}

pub(crate) fn validate_render_pass_begin(
    state: &DeviceState,
    info: &RenderPassBeginInfo,
) -> Result<(), RhiError> {
    let framebuffer = state
        .framebuffers
        .get(info.framebuffer)
        .ok_or(RhiError::InvalidHandle("framebuffer"))?;
    let render_pass = state
        .render_passes
        .get(framebuffer.desc.render_pass)
        .ok_or(RhiError::InvalidHandle("render pass"))?;
    let area = info.render_area;
    if area.width == 0 || area.height == 0 {
        return Err(RhiError::InvalidArgument(
            "render area width and height must be greater than zero".to_string(),
        ));
    }
    if area.x < 0 || area.y < 0 {
        return Err(RhiError::InvalidArgument(
            "render area origin must not be negative".to_string(),
        ));
    }
    if i64::from(area.x) + i64::from(area.width) > i64::from(framebuffer.desc.width)
        || i64::from(area.y) + i64::from(area.height) > i64::from(framebuffer.desc.height)
    {
        return Err(RhiError::InvalidArgument(
            "render area exceeds framebuffer dimensions".to_string(),
        ));
    }
    if info.clear_colors.len() != render_pass.desc.color_attachments.len() {
        return Err(RhiError::InvalidArgument(format!(
            "expected {} clear color values for render pass, got {}",
            render_pass.desc.color_attachments.len(),
            info.clear_colors.len()
        )));
    }
    for (index, (clear, attachment)) in info
        .clear_colors
        .iter()
        .zip(render_pass.desc.color_attachments.iter())
        .enumerate()
    {
        let valid = if attachment.format.is_uint() {
            matches!(clear, ClearColorValue::Uint(_))
        } else {
            matches!(clear, ClearColorValue::Float(_))
        };
        if !valid {
            return Err(RhiError::InvalidArgument(format!(
                "clear color {index} type does not match attachment format {:?}",
                attachment.format
            )));
        }
    }
    match &render_pass.desc.depth_stencil {
        None => {
            if info.clear_depth_stencil.is_some() {
                return Err(RhiError::InvalidArgument(
                    "render pass has no depth/stencil attachment but clear values were provided"
                        .to_string(),
                ));
            }
        }
        Some(depth) => {
            let needs_clear = depth.load_op == AttachmentLoadOp::Clear
                || depth.stencil_load_op == Some(AttachmentLoadOp::Clear);
            if needs_clear && info.clear_depth_stencil.is_none() {
                return Err(RhiError::InvalidArgument(
                    "depth/stencil clear value is required by the render pass load operation"
                        .to_string(),
                ));
            }
        }
    }
    Ok(())
}
