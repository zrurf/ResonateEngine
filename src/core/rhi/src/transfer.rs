//! Explicit transfer commands: buffer/texture copies, resolves, and clears.

use crate::commands::check_recording_encoder;
use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{CommandListHandle, TextureHandle};
use crate::state::DeviceState;
use crate::sync::{TextureLayout, array_layer_count};
use crate::types::{
    BufferTextureCopy, BufferUsage, EncoderKind, TextureClear, TextureClearValue, TextureCopy,
    TextureDesc, TextureDimension, TextureExtent, TextureOrigin, TextureResolve,
    TextureSubresourceRegion, TextureUsage,
};

impl Device {
    /// Record a buffer-to-texture copy inside a transfer encoder.
    pub fn command_copy_buffer_to_texture(
        &self,
        list: CommandListHandle,
        copy: BufferTextureCopy,
    ) -> Result<(), RhiError> {
        self.record_buffer_texture_copy(list, copy, true)
    }

    /// Record a texture-to-buffer copy inside a transfer encoder.
    pub fn command_copy_texture_to_buffer(
        &self,
        list: CommandListHandle,
        copy: BufferTextureCopy,
    ) -> Result<(), RhiError> {
        self.record_buffer_texture_copy(list, copy, false)
    }

    fn record_buffer_texture_copy(
        &self,
        list: CommandListHandle,
        copy: BufferTextureCopy,
        buffer_to_texture: bool,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let command = if buffer_to_texture {
            "copy_buffer_to_texture"
        } else {
            "copy_texture_to_buffer"
        };
        check_recording_encoder(&state, list, command, &[EncoderKind::Transfer])?;
        let buffer_desc = state
            .buffers
            .get(copy.buffer)
            .ok_or(RhiError::InvalidHandle(if buffer_to_texture {
                "source buffer"
            } else {
                "destination buffer"
            }))?
            .desc
            .clone();
        let texture_desc = state
            .textures
            .get(copy.texture.texture)
            .ok_or(RhiError::InvalidHandle("texture"))?
            .desc
            .clone();
        let (required_buffer_usage, buffer_usage_name, required_texture_usage, expected_layout) =
            if buffer_to_texture {
                (
                    BufferUsage::COPY_SRC,
                    "COPY_SRC",
                    TextureUsage::COPY_DST,
                    TextureLayout::TransferDstOptimal,
                )
            } else {
                (
                    BufferUsage::COPY_DST,
                    "COPY_DST",
                    TextureUsage::COPY_SRC,
                    TextureLayout::TransferSrcOptimal,
                )
            };
        if !buffer_desc.usage.contains(required_buffer_usage) {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: buffer is missing {buffer_usage_name} usage"
            )));
        }
        if !texture_desc.usage.contains(required_texture_usage) {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: texture is missing {required_texture_usage:?} usage"
            )));
        }
        if texture_desc.sample_count != 1 {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: transfer copies require a single-sampled texture"
            )));
        }
        validate_texture_region(&texture_desc, &copy.texture, command)?;
        if copy.bytes_per_row == 0 {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: bytes_per_row must be greater than zero"
            )));
        }
        if copy.rows_per_image == 0 {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: rows_per_image must be greater than zero"
            )));
        }
        let row_bytes =
            u64::from(copy.texture.extent.width) * u64::from(texture_desc.format.bytes_per_pixel());
        if u64::from(copy.bytes_per_row) < row_bytes {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: bytes_per_row {} is smaller than required row size {row_bytes}",
                copy.bytes_per_row
            )));
        }
        if copy.rows_per_image < copy.texture.extent.height {
            return Err(RhiError::InvalidArgument(format!(
                "{command}: rows_per_image {} is smaller than required row count {}",
                copy.rows_per_image, copy.texture.extent.height
            )));
        }
        let stride = u64::from(copy.bytes_per_row);
        let rows = u64::from(copy.rows_per_image);
        let depth = u64::from(copy.texture.extent.depth);
        let slice_stride = stride.checked_mul(rows).ok_or_else(|| {
            RhiError::InvalidArgument(format!("{command}: image stride overflows"))
        })?;
        let last_slice = stride
            .checked_mul(u64::from(copy.texture.extent.height - 1))
            .and_then(|value| value.checked_add(row_bytes))
            .ok_or_else(|| RhiError::InvalidArgument(format!("{command}: row span overflows")))?;
        let required = slice_stride
            .checked_mul(depth - 1)
            .and_then(|value| value.checked_add(last_slice))
            .ok_or_else(|| {
                RhiError::InvalidArgument(format!("{command}: buffer range overflows u64"))
            })?;
        let end = copy.buffer_offset.checked_add(required).ok_or_else(|| {
            RhiError::InvalidArgument(format!("{command}: buffer range overflows"))
        })?;
        if end > buffer_desc.size {
            return Err(RhiError::CopyOutOfBounds {
                offset: copy.buffer_offset,
                end,
                size: buffer_desc.size,
            });
        }
        if self.validation_enabled() {
            validate_subresource_layout(
                &state,
                list,
                copy.texture.texture,
                &texture_desc,
                &copy.texture,
                expected_layout,
                command,
            )?;
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_copy_buffer_to_texture(list, &copy, buffer_to_texture)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        if buffer_to_texture {
            list.buffer_to_texture_copies.push(copy);
        } else {
            list.texture_to_buffer_copies.push(copy);
        }
        Ok(())
    }

    /// Record a region copy between two textures inside a transfer encoder.
    pub fn command_copy_texture(
        &self,
        list: CommandListHandle,
        copy: TextureCopy,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(&state, list, "copy_texture", &[EncoderKind::Transfer])?;
        let src_desc = state
            .textures
            .get(copy.src.texture)
            .ok_or(RhiError::InvalidHandle("source texture"))?
            .desc
            .clone();
        let dst_desc = state
            .textures
            .get(copy.dst.texture)
            .ok_or(RhiError::InvalidHandle("destination texture"))?
            .desc
            .clone();
        if copy.src.texture == copy.dst.texture {
            return Err(RhiError::InvalidArgument(
                "copy_texture: overlapping self-copy is not permitted".to_string(),
            ));
        }
        if !src_desc.usage.contains(TextureUsage::COPY_SRC) {
            return Err(RhiError::InvalidArgument(
                "copy_texture: source texture is missing COPY_SRC usage".to_string(),
            ));
        }
        if !dst_desc.usage.contains(TextureUsage::COPY_DST) {
            return Err(RhiError::InvalidArgument(
                "copy_texture: destination texture is missing COPY_DST usage".to_string(),
            ));
        }
        if src_desc.sample_count != 1 || dst_desc.sample_count != 1 {
            return Err(RhiError::InvalidArgument(
                "copy_texture: texture copies require single-sampled textures".to_string(),
            ));
        }
        if src_desc.format != dst_desc.format {
            return Err(RhiError::InvalidArgument(format!(
                "copy_texture: source format {:?} does not match destination format {:?}",
                src_desc.format, dst_desc.format
            )));
        }
        if src_desc.dimension != dst_desc.dimension {
            return Err(RhiError::InvalidArgument(format!(
                "copy_texture: source dimension {:?} does not match destination dimension {:?}",
                src_desc.dimension, dst_desc.dimension
            )));
        }
        validate_texture_region(&src_desc, &copy.src, "copy_texture")?;
        validate_texture_region(&dst_desc, &copy.dst, "copy_texture")?;
        if copy.src.extent != copy.dst.extent {
            return Err(RhiError::InvalidArgument(format!(
                "copy_texture: source extent {:?} and destination extent {:?} do not match",
                copy.src.extent, copy.dst.extent
            )));
        }
        if self.validation_enabled() {
            validate_subresource_layout(
                &state,
                list,
                copy.src.texture,
                &src_desc,
                &copy.src,
                TextureLayout::TransferSrcOptimal,
                "copy_texture",
            )?;
            validate_subresource_layout(
                &state,
                list,
                copy.dst.texture,
                &dst_desc,
                &copy.dst,
                TextureLayout::TransferDstOptimal,
                "copy_texture",
            )?;
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_copy_texture(list, &copy)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        list.texture_copies.push(copy);
        Ok(())
    }

    /// Record an MSAA resolve inside a transfer encoder.
    ///
    /// The resolve must cover the full source and destination subresources.
    /// Both textures require `COLOR_ATTACHMENT` usage and matching color
    /// formats; the source must be multisampled and the destination must use
    /// a sample count of one.
    pub fn command_resolve_texture(
        &self,
        list: CommandListHandle,
        resolve: TextureResolve,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(&state, list, "resolve_texture", &[EncoderKind::Transfer])?;
        let src_desc = state
            .textures
            .get(resolve.src.texture)
            .ok_or(RhiError::InvalidHandle("source texture"))?
            .desc
            .clone();
        let dst_desc = state
            .textures
            .get(resolve.dst.texture)
            .ok_or(RhiError::InvalidHandle("destination texture"))?
            .desc
            .clone();
        if resolve.src.texture == resolve.dst.texture {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: source and destination textures must differ".to_string(),
            ));
        }
        if src_desc.sample_count <= 1 {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: source texture must be multisampled".to_string(),
            ));
        }
        if dst_desc.sample_count != 1 {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: destination texture must have sample count 1".to_string(),
            ));
        }
        if src_desc.format != dst_desc.format {
            return Err(RhiError::InvalidArgument(format!(
                "resolve_texture: source format {:?} does not match destination format {:?}",
                src_desc.format, dst_desc.format
            )));
        }
        if src_desc.format.is_depth_stencil() {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: depth/stencil resolves are not supported".to_string(),
            ));
        }
        if src_desc.dimension != dst_desc.dimension {
            return Err(RhiError::InvalidArgument(format!(
                "resolve_texture: source dimension {:?} does not match destination dimension {:?}",
                src_desc.dimension, dst_desc.dimension
            )));
        }
        if !src_desc.usage.contains(TextureUsage::COLOR_ATTACHMENT)
            || !dst_desc.usage.contains(TextureUsage::COLOR_ATTACHMENT)
        {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: both textures require COLOR_ATTACHMENT usage".to_string(),
            ));
        }
        let src_extent = validate_texture_region(&src_desc, &resolve.src, "resolve_texture")?;
        let dst_extent = validate_texture_region(&dst_desc, &resolve.dst, "resolve_texture")?;
        if src_extent != dst_extent {
            return Err(RhiError::InvalidArgument(format!(
                "resolve_texture: source extent {src_extent:?} and destination extent {dst_extent:?} do not match"
            )));
        }
        if resolve.src.origin != TextureOrigin::ZERO
            || resolve.dst.origin != TextureOrigin::ZERO
            || resolve.src.extent != src_extent
            || resolve.dst.extent != dst_extent
        {
            return Err(RhiError::InvalidArgument(
                "resolve_texture: resolve must cover the full texture subresource".to_string(),
            ));
        }
        if self.validation_enabled() {
            validate_subresource_layout(
                &state,
                list,
                resolve.src.texture,
                &src_desc,
                &resolve.src,
                TextureLayout::TransferSrcOptimal,
                "resolve_texture",
            )?;
            validate_subresource_layout(
                &state,
                list,
                resolve.dst.texture,
                &dst_desc,
                &resolve.dst,
                TextureLayout::TransferDstOptimal,
                "resolve_texture",
            )?;
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_resolve_texture(list, &resolve)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        list.texture_resolves.push(resolve);
        Ok(())
    }

    /// Record a transfer clear of a texture subresource region.
    pub fn command_clear_texture(
        &self,
        list: CommandListHandle,
        clear: TextureClear,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(&state, list, "clear_texture", &[EncoderKind::Transfer])?;
        let desc = state
            .textures
            .get(clear.region.texture)
            .ok_or(RhiError::InvalidHandle("texture"))?
            .desc
            .clone();
        if !desc.usage.contains(TextureUsage::COPY_DST) {
            return Err(RhiError::InvalidArgument(
                "clear_texture: texture is missing COPY_DST usage".to_string(),
            ));
        }
        validate_texture_region(&desc, &clear.region, "clear_texture")?;
        match clear.value {
            TextureClearValue::Color(value) => {
                if desc.format.is_depth_stencil() {
                    return Err(RhiError::InvalidArgument(format!(
                        "clear_texture: color clear cannot target depth/stencil format {:?}",
                        desc.format
                    )));
                }
                let valid = if desc.format.is_uint() {
                    matches!(value, crate::ClearColorValue::Uint(_))
                } else {
                    matches!(value, crate::ClearColorValue::Float(_))
                };
                if !valid {
                    return Err(RhiError::InvalidArgument(format!(
                        "clear_texture: clear color type does not match format {:?}",
                        desc.format
                    )));
                }
            }
            TextureClearValue::DepthStencil(_) => {
                if !desc.format.is_depth_stencil() {
                    return Err(RhiError::InvalidArgument(format!(
                        "clear_texture: depth/stencil clear cannot target format {:?}",
                        desc.format
                    )));
                }
            }
        }
        if self.validation_enabled() {
            validate_subresource_layout(
                &state,
                list,
                clear.region.texture,
                &desc,
                &clear.region,
                TextureLayout::TransferDstOptimal,
                "clear_texture",
            )?;
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_clear_texture(list, &clear)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        list.texture_clears.push(clear);
        Ok(())
    }

    pub fn command_list_buffer_to_texture_copies(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<BufferTextureCopy>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.buffer_to_texture_copies.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_texture_to_buffer_copies(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<BufferTextureCopy>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.texture_to_buffer_copies.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_texture_copies(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<TextureCopy>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.texture_copies.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_texture_resolves(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<TextureResolve>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.texture_resolves.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_texture_clears(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<TextureClear>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.texture_clears.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }
}

fn mip_extent(desc: &TextureDesc, mip_level: u32) -> TextureExtent {
    let width = (desc.width >> mip_level).max(1);
    let height = (desc.height >> mip_level).max(1);
    let depth = if desc.dimension == TextureDimension::D3 {
        (desc.depth_or_layers >> mip_level).max(1)
    } else {
        1
    };
    TextureExtent::new(width, height, depth)
}

fn validate_texture_region(
    desc: &TextureDesc,
    region: &TextureSubresourceRegion,
    command: &str,
) -> Result<TextureExtent, RhiError> {
    if region.mip_level >= desc.mip_levels {
        return Err(RhiError::InvalidArgument(format!(
            "{command}: mip level {} exceeds {} mip levels",
            region.mip_level, desc.mip_levels
        )));
    }
    let layers = array_layer_count(desc);
    if region.array_layer >= layers {
        return Err(RhiError::InvalidArgument(format!(
            "{command}: array layer {} exceeds {} layers",
            region.array_layer, layers
        )));
    }
    if region.extent.width == 0 || region.extent.height == 0 || region.extent.depth == 0 {
        return Err(RhiError::InvalidArgument(format!(
            "{command}: texture region extent must be greater than zero"
        )));
    }
    match desc.dimension {
        TextureDimension::D1 => {
            if region.origin.y != 0
                || region.origin.z != 0
                || region.extent.height != 1
                || region.extent.depth != 1
            {
                return Err(RhiError::InvalidArgument(format!(
                    "{command}: 1D texture region must use y=0, z=0, height=1, depth=1"
                )));
            }
        }
        TextureDimension::D2 => {
            if region.origin.z != 0 || region.extent.depth != 1 {
                return Err(RhiError::InvalidArgument(format!(
                    "{command}: 2D texture region must use z=0 and depth=1"
                )));
            }
        }
        TextureDimension::D3 => {}
    }
    let extent = mip_extent(desc, region.mip_level);
    let end_x = region
        .origin
        .x
        .checked_add(region.extent.width)
        .ok_or_else(|| RhiError::InvalidArgument(format!("{command}: x range overflows u32")))?;
    let end_y = region
        .origin
        .y
        .checked_add(region.extent.height)
        .ok_or_else(|| RhiError::InvalidArgument(format!("{command}: y range overflows u32")))?;
    let end_z = region
        .origin
        .z
        .checked_add(region.extent.depth)
        .ok_or_else(|| RhiError::InvalidArgument(format!("{command}: z range overflows u32")))?;
    if end_x > extent.width || end_y > extent.height || end_z > extent.depth {
        return Err(RhiError::InvalidArgument(format!(
            "{command}: region origin ({}, {}, {}) + extent ({}, {}, {}) exceeds mip {} extent ({}, {}, {})",
            region.origin.x,
            region.origin.y,
            region.origin.z,
            region.extent.width,
            region.extent.height,
            region.extent.depth,
            region.mip_level,
            extent.width,
            extent.height,
            extent.depth
        )));
    }
    Ok(extent)
}

fn validate_subresource_layout(
    state: &DeviceState,
    list: CommandListHandle,
    texture: TextureHandle,
    desc: &TextureDesc,
    region: &TextureSubresourceRegion,
    expected: TextureLayout,
    command: &str,
) -> Result<(), RhiError> {
    let layers = array_layer_count(desc) as usize;
    let index = region.mip_level as usize * layers + region.array_layer as usize;
    let resource = state
        .textures
        .get(texture)
        .ok_or(RhiError::InvalidHandle("texture"))?;
    let simulated = state
        .command_lists
        .get(list)
        .and_then(|command_list| command_list.simulated_layouts.get(&texture));
    let current = simulated.unwrap_or(&resource.layouts)[index];
    if current != expected {
        return Err(RhiError::InvalidResourceState(format!(
            "{command} requires layout {expected:?} for mip {} layer {}, but current layout is {current:?}",
            region.mip_level, region.array_layer
        )));
    }
    Ok(())
}
