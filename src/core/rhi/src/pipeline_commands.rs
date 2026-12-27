//! Pipeline binding, push constants, input assembly, and draw/dispatch recording.

use crate::commands::{check_recording_thread, encoder_name};
use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{
    BindingSetHandle, BufferHandle, CommandListHandle, ComputePipelineHandle,
    GraphicsPipelineHandle, PipelineLayoutHandle,
};
use crate::pipeline::{BindingResource, ShaderStageFlags, validate_scissor, validate_viewport};
use crate::state::{
    BoundBindingSet, CommandListResource, DeviceState, IndexBufferBinding, OpenEncoder,
    VertexBufferBinding,
};
use crate::types::{
    BufferUsage, CommandListState, DispatchCommand, DrawCommand, IndexFormat, IndirectDispatch,
    IndirectDraw, IndirectDrawBatch, IndirectDrawKind, RecordedCommand, Rect2D, Viewport,
};

impl Device {
    pub(crate) fn command_set_graphics_pipeline(
        &self,
        list: CommandListHandle,
        pipeline: GraphicsPipelineHandle,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, framebuffer) =
            require_render_encoder(&state, list, "set_graphics_pipeline")?;
        let desc = state
            .graphics_pipelines
            .get(pipeline)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
            .desc
            .clone();
        let framebuffer_pass = state
            .framebuffers
            .get(framebuffer)
            .ok_or(RhiError::InvalidHandle("framebuffer"))?
            .desc
            .render_pass;
        if desc.render_pass != framebuffer_pass {
            return Err(RhiError::InvalidArgument(
                "graphics pipeline render pass does not match the active framebuffer".to_string(),
            ));
        }
        if desc.subpass != command_list.encoder_state.subpass {
            return Err(RhiError::InvalidArgument(format!(
                "graphics pipeline targets subpass {}, but the encoder is recording subpass {}",
                desc.subpass, command_list.encoder_state.subpass
            )));
        }
        let changed = command_list.encoder_state.graphics_pipeline != Some(pipeline);
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_graphics_pipeline(list, pipeline)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.graphics_pipeline = Some(pipeline);
        command_list.encoder_state.compute_pipeline = None;
        if changed {
            command_list.encoder_state.bound_sets = std::array::from_fn(|_| None);
        }
        command_list
            .commands
            .push(RecordedCommand::BindGraphicsPipeline(pipeline));
        Ok(())
    }

    pub(crate) fn command_set_compute_pipeline(
        &self,
        list: CommandListHandle,
        pipeline: ComputePipelineHandle,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let command_list = require_compute_encoder(&state, list, "set_compute_pipeline")?;
        if state.compute_pipelines.get(pipeline).is_none() {
            return Err(RhiError::InvalidHandle("compute pipeline"));
        }
        let changed = command_list.encoder_state.compute_pipeline != Some(pipeline);
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_compute_pipeline(list, pipeline)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.compute_pipeline = Some(pipeline);
        command_list.encoder_state.graphics_pipeline = None;
        if changed {
            command_list.encoder_state.bound_sets = std::array::from_fn(|_| None);
        }
        command_list
            .commands
            .push(RecordedCommand::BindComputePipeline(pipeline));
        Ok(())
    }

    pub(crate) fn command_bind_binding_set(
        &self,
        list: CommandListHandle,
        group: u32,
        set: BindingSetHandle,
        dynamic_offsets: &[u32],
    ) -> Result<(), RhiError> {
        let caps = self.caps();
        let state = self.lock_state();
        let command_list = require_graphics_or_compute_encoder(&state, list, "bind_binding_set")?;
        let encoder = command_list
            .encoder
            .expect("encoder helper guarantees an open encoder");
        let layout_handle =
            pipeline_layout_for_encoder(&state, command_list, encoder, "bind_binding_set")?;
        if group >= 4 || group >= caps.limits.max_bind_groups {
            return Err(RhiError::InvalidArgument(format!(
                "binding group {group} exceeds the four physical binding groups / device limit {}",
                caps.limits.max_bind_groups
            )));
        }
        let pipeline_layout = state
            .pipeline_layouts
            .get(layout_handle)
            .ok_or(RhiError::InvalidHandle("pipeline layout"))?
            .desc
            .clone();
        let set_resource = state
            .binding_sets
            .get(set)
            .ok_or(RhiError::InvalidHandle("binding set"))?;
        if set_resource.layout != pipeline_layout.binding_layout {
            return Err(RhiError::InvalidArgument(
                "binding set layout does not match the bound pipeline layout".to_string(),
            ));
        }
        let layout = state
            .binding_layouts
            .get(pipeline_layout.binding_layout)
            .ok_or(RhiError::InvalidHandle("binding layout"))?
            .desc
            .clone();
        let mut dynamic_bindings: Vec<_> = layout
            .bindings
            .iter()
            .filter(|binding| binding.group == group && binding.dynamic_offset)
            .collect();
        dynamic_bindings.sort_by_key(|binding| binding.binding);
        if dynamic_offsets.len() != dynamic_bindings.len() {
            return Err(RhiError::InvalidArgument(format!(
                "binding group {group} expects {} dynamic offsets, got {}",
                dynamic_bindings.len(),
                dynamic_offsets.len()
            )));
        }
        for (offset, binding) in dynamic_offsets.iter().zip(dynamic_bindings.iter()) {
            let alignment = match binding.kind {
                crate::BindingType::UniformBuffer => caps.limits.uniform_buffer_alignment,
                crate::BindingType::StorageBuffer => {
                    caps.limits.min_storage_buffer_offset_alignment
                }
                _ => {
                    return Err(RhiError::InvalidArgument(
                        "dynamic offset binding has a non-buffer binding type".to_string(),
                    ));
                }
            };
            if alignment != 0 && !offset.is_multiple_of(alignment) {
                return Err(RhiError::InvalidArgument(format!(
                    "dynamic offset {offset} for binding {} is not aligned to {alignment}",
                    binding.binding
                )));
            }
            let Some(resource) = set_resource
                .writes
                .get(&(group, binding.binding, 0))
                .copied()
            else {
                return Err(RhiError::InvalidArgument(format!(
                    "dynamic binding ({group}, {}) has no buffer written in the binding set",
                    binding.binding
                )));
            };
            let BindingResource::Buffer {
                buffer,
                offset: base_offset,
                size,
            } = resource
            else {
                return Err(RhiError::InvalidArgument(format!(
                    "dynamic binding ({group}, {}) is not backed by a buffer",
                    binding.binding
                )));
            };
            let buffer_desc = state
                .buffers
                .get(buffer)
                .ok_or(RhiError::InvalidHandle("buffer"))?
                .desc
                .clone();
            let end = u64::from(*offset)
                .checked_add(base_offset)
                .and_then(|value| value.checked_add(size))
                .ok_or_else(|| {
                    RhiError::InvalidArgument(
                        "dynamic buffer binding range overflows u64".to_string(),
                    )
                })?;
            if end > buffer_desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "dynamic buffer binding range ends at {end}, exceeding buffer size {}",
                    buffer_desc.size
                )));
            }
        }
        let encoder_kind = encoder.kind();
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_bind_binding_set(
                list,
                encoder_kind,
                layout_handle,
                group,
                set,
                dynamic_offsets,
            )?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.bound_sets[group as usize] = Some(BoundBindingSet {
            set,
            dynamic_offsets: dynamic_offsets.to_vec(),
        });
        command_list.commands.push(RecordedCommand::BindBindingSet {
            group,
            set,
            dynamic_offsets: dynamic_offsets.to_vec(),
        });
        Ok(())
    }

    pub(crate) fn command_push_constants(
        &self,
        list: CommandListHandle,
        stages: ShaderStageFlags,
        offset: u32,
        data: &[u8],
    ) -> Result<(), RhiError> {
        let caps = self.caps();
        let state = self.lock_state();
        let command_list = require_graphics_or_compute_encoder(&state, list, "push_constants")?;
        let encoder = command_list
            .encoder
            .expect("encoder helper guarantees an open encoder");
        let layout_handle =
            pipeline_layout_for_encoder(&state, command_list, encoder, "push_constants")?;
        if stages.is_empty() || stages.bits() & !ShaderStageFlags::ALL.bits() != 0 {
            return Err(RhiError::InvalidArgument(
                "push constants require a non-empty valid shader stage mask".to_string(),
            ));
        }
        let allowed = match encoder {
            OpenEncoder::RenderPass { .. } => ShaderStageFlags::ALL_GRAPHICS,
            OpenEncoder::Compute => ShaderStageFlags::COMPUTE,
            OpenEncoder::Transfer => ShaderStageFlags::NONE,
        };
        if stages.bits() & !allowed.bits() != 0 {
            return Err(RhiError::InvalidArgument(
                "push constant stages are not supported by the active encoder".to_string(),
            ));
        }
        if data.is_empty() {
            return Err(RhiError::InvalidArgument(
                "push constant data must not be empty".to_string(),
            ));
        }
        let length = u32::try_from(data.len()).map_err(|_| {
            RhiError::InvalidArgument("push constant data exceeds u32 addressable size".to_string())
        })?;
        if !offset.is_multiple_of(4) || !length.is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "push constant offset and size must be multiples of 4".to_string(),
            ));
        }
        let end = offset.checked_add(length).ok_or_else(|| {
            RhiError::InvalidArgument("push constant range overflows u32".to_string())
        })?;
        if end > caps.limits.max_push_constant_bytes {
            return Err(RhiError::InvalidArgument(format!(
                "push constant range [{offset}, {end}) exceeds device limit {}",
                caps.limits.max_push_constant_bytes
            )));
        }
        let layout = state
            .pipeline_layouts
            .get(layout_handle)
            .ok_or(RhiError::InvalidHandle("pipeline layout"))?
            .desc
            .clone();
        for (flag, label) in [
            (ShaderStageFlags::VERTEX, "vertex"),
            (ShaderStageFlags::FRAGMENT, "fragment"),
            (ShaderStageFlags::COMPUTE, "compute"),
        ] {
            if !stages.contains(flag) {
                continue;
            }
            let covered = layout.push_constant_ranges.iter().any(|range| {
                range.stages.contains(flag)
                    && offset >= range.offset
                    && end <= range.offset.saturating_add(range.size)
            });
            if !covered {
                return Err(RhiError::InvalidArgument(format!(
                    "push constant range [{offset}, {end}) is not covered for the {label} stage"
                )));
            }
        }
        for range in &layout.push_constant_ranges {
            let range_end = range.offset.saturating_add(range.size);
            let overlaps = offset < range_end && range.offset < end;
            if overlaps && range.stages.bits() & !stages.bits() != 0 {
                return Err(RhiError::InvalidArgument(
                    "push constant stages must include every stage of each overlapping range"
                        .to_string(),
                ));
            }
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_push_constants(list, layout_handle, stages, offset, data)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.commands.push(RecordedCommand::PushConstants {
            stages,
            offset,
            data: data.to_vec(),
        });
        Ok(())
    }

    pub(crate) fn command_set_vertex_buffer(
        &self,
        list: CommandListHandle,
        slot: u32,
        buffer: BufferHandle,
        offset: u64,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, _) = require_render_encoder(&state, list, "set_vertex_buffer")?;
        let pipeline_handle = command_list
            .encoder_state
            .graphics_pipeline
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "set a graphics pipeline before binding vertex buffers".to_string(),
                )
            })?;
        let pipeline = state
            .graphics_pipelines
            .get(pipeline_handle)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
            .desc
            .clone();
        if slot as usize >= pipeline.vertex_buffers.len() {
            return Err(RhiError::InvalidArgument(format!(
                "vertex buffer slot {slot} is not declared by the bound pipeline ({} slots)",
                pipeline.vertex_buffers.len()
            )));
        }
        let desc = state
            .buffers
            .get(buffer)
            .ok_or(RhiError::InvalidHandle("vertex buffer"))?
            .desc
            .clone();
        if !desc.usage.contains(BufferUsage::VERTEX) {
            return Err(RhiError::InvalidArgument(
                "buffer is missing VERTEX usage".to_string(),
            ));
        }
        if offset >= desc.size {
            return Err(RhiError::InvalidArgument(format!(
                "vertex buffer offset {offset} is outside buffer size {}",
                desc.size
            )));
        }
        if !offset.is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "vertex buffer offset must be a multiple of 4".to_string(),
            ));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_vertex_buffer(list, slot, buffer, offset)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .encoder_state
            .vertex_buffers
            .insert(slot, VertexBufferBinding { buffer, offset });
        command_list
            .commands
            .push(RecordedCommand::SetVertexBuffer {
                slot,
                buffer,
                offset,
            });
        Ok(())
    }

    pub(crate) fn command_set_index_buffer(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        format: IndexFormat,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, _) = require_render_encoder(&state, list, "set_index_buffer")?;
        if command_list.encoder_state.graphics_pipeline.is_none() {
            return Err(RhiError::InvalidArgument(
                "set a graphics pipeline before binding an index buffer".to_string(),
            ));
        }
        let desc = state
            .buffers
            .get(buffer)
            .ok_or(RhiError::InvalidHandle("index buffer"))?
            .desc
            .clone();
        if !desc.usage.contains(BufferUsage::INDEX) {
            return Err(RhiError::InvalidArgument(
                "buffer is missing INDEX usage".to_string(),
            ));
        }
        if !offset.is_multiple_of(format.byte_size()) {
            return Err(RhiError::InvalidArgument(format!(
                "index buffer offset {offset} is not aligned to {} bytes",
                format.byte_size()
            )));
        }
        let end = offset.checked_add(format.byte_size()).ok_or_else(|| {
            RhiError::InvalidArgument("index buffer range overflows u64".to_string())
        })?;
        if end > desc.size {
            return Err(RhiError::InvalidArgument(format!(
                "index buffer requires at least one index in buffer of size {}",
                desc.size
            )));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_index_buffer(list, buffer, offset, format)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.index_buffer = Some(IndexBufferBinding {
            buffer,
            offset,
            format,
        });
        command_list.commands.push(RecordedCommand::SetIndexBuffer {
            buffer,
            offset,
            format,
        });
        Ok(())
    }

    pub(crate) fn command_set_viewport(
        &self,
        list: CommandListHandle,
        viewport: Viewport,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        require_render_encoder(&state, list, "set_viewport")?;
        validate_viewport(viewport)?;
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_viewport(list, viewport)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.viewport = Some(viewport);
        command_list
            .commands
            .push(RecordedCommand::SetViewport(viewport));
        Ok(())
    }

    pub(crate) fn command_set_scissor(
        &self,
        list: CommandListHandle,
        scissor: Rect2D,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (_, framebuffer) = require_render_encoder(&state, list, "set_scissor")?;
        validate_scissor(scissor)?;
        let framebuffer_desc = state
            .framebuffers
            .get(framebuffer)
            .ok_or(RhiError::InvalidHandle("framebuffer"))?
            .desc
            .clone();
        if i64::from(scissor.x) + i64::from(scissor.width) > i64::from(framebuffer_desc.width)
            || i64::from(scissor.y) + i64::from(scissor.height) > i64::from(framebuffer_desc.height)
        {
            return Err(RhiError::InvalidArgument(
                "scissor rectangle exceeds the framebuffer dimensions".to_string(),
            ));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_set_scissor(list, scissor)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.scissor = Some(scissor);
        command_list
            .commands
            .push(RecordedCommand::SetScissor(scissor));
        Ok(())
    }

    pub(crate) fn command_draw(
        &self,
        list: CommandListHandle,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, _) = require_render_encoder(&state, list, "draw")?;
        let pipeline_handle = command_list
            .encoder_state
            .graphics_pipeline
            .ok_or_else(|| {
                RhiError::InvalidArgument("set a graphics pipeline before drawing".to_string())
            })?;
        let pipeline = state
            .graphics_pipelines
            .get(pipeline_handle)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
            .desc
            .clone();
        for (index, layout) in pipeline.vertex_buffers.iter().enumerate() {
            if layout.attributes.is_empty() {
                continue;
            }
            let slot = index as u32;
            let binding = command_list
                .encoder_state
                .vertex_buffers
                .get(&slot)
                .copied()
                .ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "vertex buffer slot {slot} must be bound before draw"
                    ))
                })?;
            if vertex_count == 0 || instance_count == 0 {
                continue;
            }
            let desc = state
                .buffers
                .get(binding.buffer)
                .ok_or(RhiError::InvalidHandle("vertex buffer"))?
                .desc
                .clone();
            let (first, count) = match layout.step_mode {
                crate::VertexStepMode::Vertex => (u64::from(first_vertex), u64::from(vertex_count)),
                crate::VertexStepMode::Instance => {
                    (u64::from(first_instance), u64::from(instance_count))
                }
            };
            let end_element = first.checked_add(count).ok_or_else(|| {
                RhiError::InvalidArgument("vertex fetch range overflows u64".to_string())
            })?;
            let bytes = u64::from(layout.stride)
                .checked_mul(end_element)
                .ok_or_else(|| {
                    RhiError::InvalidArgument("vertex fetch byte size overflows u64".to_string())
                })?;
            let end = binding.offset.checked_add(bytes).ok_or_else(|| {
                RhiError::InvalidArgument("vertex buffer range overflows u64".to_string())
            })?;
            if end > desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "vertex buffer slot {slot} requires {end} bytes but buffer size is {}",
                    desc.size
                )));
            }
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_draw(
                list,
                vertex_count,
                instance_count,
                first_vertex,
                first_instance,
            )?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::Draw(DrawCommand::Draw {
                vertex_count,
                instance_count,
                first_vertex,
                first_instance,
            }));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_draw_indexed(
        &self,
        list: CommandListHandle,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, _) = require_render_encoder(&state, list, "draw_indexed")?;
        let pipeline_handle = command_list
            .encoder_state
            .graphics_pipeline
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "set a graphics pipeline before drawing indexed".to_string(),
                )
            })?;
        let pipeline = state
            .graphics_pipelines
            .get(pipeline_handle)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
            .desc
            .clone();
        let index_binding = command_list.encoder_state.index_buffer.ok_or_else(|| {
            RhiError::InvalidArgument("index buffer must be bound before draw_indexed".to_string())
        })?;
        if index_count > 0 && instance_count > 0 {
            let index_desc = state
                .buffers
                .get(index_binding.buffer)
                .ok_or(RhiError::InvalidHandle("index buffer"))?
                .desc
                .clone();
            let end_index = u64::from(first_index)
                .checked_add(u64::from(index_count))
                .ok_or_else(|| {
                    RhiError::InvalidArgument("indexed draw range overflows u64".to_string())
                })?;
            let bytes = end_index
                .checked_mul(index_binding.format.byte_size())
                .ok_or_else(|| {
                    RhiError::InvalidArgument("indexed draw byte range overflows u64".to_string())
                })?;
            let end = index_binding.offset.checked_add(bytes).ok_or_else(|| {
                RhiError::InvalidArgument("index buffer range overflows u64".to_string())
            })?;
            if end > index_desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "indexed draw requires index buffer bytes up to {end}, exceeding buffer size {}",
                    index_desc.size
                )));
            }
        }
        for (index, layout) in pipeline.vertex_buffers.iter().enumerate() {
            if layout.attributes.is_empty() {
                continue;
            }
            let slot = index as u32;
            let binding = command_list
                .encoder_state
                .vertex_buffers
                .get(&slot)
                .copied()
                .ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "vertex buffer slot {slot} must be bound before draw_indexed"
                    ))
                })?;
            if instance_count == 0 || layout.step_mode != crate::VertexStepMode::Instance {
                continue;
            }
            let desc = state
                .buffers
                .get(binding.buffer)
                .ok_or(RhiError::InvalidHandle("vertex buffer"))?
                .desc
                .clone();
            let end_element = u64::from(first_instance)
                .checked_add(u64::from(instance_count))
                .ok_or_else(|| {
                    RhiError::InvalidArgument("instance fetch range overflows u64".to_string())
                })?;
            let bytes = u64::from(layout.stride)
                .checked_mul(end_element)
                .ok_or_else(|| {
                    RhiError::InvalidArgument("instance fetch size overflows u64".to_string())
                })?;
            let end = binding.offset.checked_add(bytes).ok_or_else(|| {
                RhiError::InvalidArgument("instance buffer range overflows u64".to_string())
            })?;
            if end > desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "instance vertex buffer slot {slot} requires {end} bytes but buffer size is {}",
                    desc.size
                )));
            }
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_draw_indexed(
                list,
                index_count,
                instance_count,
                first_index,
                base_vertex,
                first_instance,
            )?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::Draw(DrawCommand::DrawIndexed {
                index_count,
                instance_count,
                first_index,
                base_vertex,
                first_instance,
            }));
        Ok(())
    }

    pub(crate) fn command_draw_indirect(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        indexed: bool,
    ) -> Result<(), RhiError> {
        let argument_size = if indexed { 20 } else { 16 };
        self.record_indirect_draw(list, buffer, offset, 1, argument_size, indexed, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn command_draw_indirect_batch(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        count: u32,
        stride: u32,
        indexed: bool,
    ) -> Result<(), RhiError> {
        if count == 0 {
            return Err(RhiError::InvalidArgument(
                "indirect draw count must be greater than zero".to_string(),
            ));
        }
        let argument_size = if indexed { 20 } else { 16 };
        if u64::from(stride) < argument_size {
            return Err(RhiError::InvalidArgument(format!(
                "indirect draw stride {stride} is smaller than the {argument_size}-byte argument"
            )));
        }
        if !stride.is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "indirect draw stride must be a multiple of 4".to_string(),
            ));
        }
        self.record_indirect_draw(list, buffer, offset, count, stride, indexed, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_indirect_draw(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        count: u32,
        stride: u32,
        indexed: bool,
        batched: bool,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let (command_list, _) = require_render_encoder(&state, list, "draw_indirect")?;
        let pipeline_handle = command_list
            .encoder_state
            .graphics_pipeline
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "set a graphics pipeline before indirect drawing".to_string(),
                )
            })?;
        let pipeline = state
            .graphics_pipelines
            .get(pipeline_handle)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
            .desc
            .clone();
        for (index, layout) in pipeline.vertex_buffers.iter().enumerate() {
            if layout.attributes.is_empty() {
                continue;
            }
            let slot = index as u32;
            if !command_list
                .encoder_state
                .vertex_buffers
                .contains_key(&slot)
            {
                return Err(RhiError::InvalidArgument(format!(
                    "vertex buffer slot {slot} must be bound before indirect draw"
                )));
            }
        }
        if indexed && command_list.encoder_state.index_buffer.is_none() {
            return Err(RhiError::InvalidArgument(
                "index buffer must be bound before indexed indirect draw".to_string(),
            ));
        }
        let argument_size = if indexed { 20 } else { 16 };
        validate_indirect_argument_batch(&state, buffer, offset, count, stride, argument_size)?;
        let kind = if indexed {
            IndirectDrawKind::DrawIndexed
        } else {
            IndirectDrawKind::Draw
        };
        drop(state);
        if let Some(backend) = &self.backend_device {
            if batched {
                backend
                    .command_draw_indirect_batch(list, buffer, offset, count, stride, indexed)?;
            } else {
                backend.command_draw_indirect(list, buffer, offset, indexed)?;
            }
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        if batched {
            command_list
                .commands
                .push(RecordedCommand::DrawIndirectBatch(IndirectDrawBatch {
                    kind,
                    buffer,
                    offset,
                    count,
                    stride,
                }));
        } else {
            command_list
                .commands
                .push(RecordedCommand::DrawIndirect(IndirectDraw {
                    kind,
                    buffer,
                    offset,
                }));
        }
        Ok(())
    }

    pub(crate) fn command_dispatch_indirect(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let command_list = require_compute_encoder(&state, list, "dispatch_indirect")?;
        if command_list.encoder_state.compute_pipeline.is_none() {
            return Err(RhiError::InvalidArgument(
                "set a compute pipeline before indirect dispatch".to_string(),
            ));
        }
        validate_indirect_argument_buffer(&state, buffer, offset, 12)?;
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_dispatch_indirect(list, buffer, offset)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::DispatchIndirect(IndirectDispatch {
                buffer,
                offset,
            }));
        Ok(())
    }

    pub(crate) fn command_dispatch(
        &self,
        list: CommandListHandle,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let command_list = require_compute_encoder(&state, list, "dispatch")?;
        if command_list.encoder_state.compute_pipeline.is_none() {
            return Err(RhiError::InvalidArgument(
                "set a compute pipeline before dispatching".to_string(),
            ));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.command_dispatch(list, x, y, z)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list
            .commands
            .push(RecordedCommand::Dispatch(DispatchCommand { x, y, z }));
        Ok(())
    }
}

fn validate_indirect_argument_buffer(
    state: &DeviceState,
    buffer: BufferHandle,
    offset: u64,
    argument_size: u64,
) -> Result<(), RhiError> {
    validate_indirect_argument_batch(
        state,
        buffer,
        offset,
        1,
        argument_size as u32,
        argument_size,
    )
}

fn validate_indirect_argument_batch(
    state: &DeviceState,
    buffer: BufferHandle,
    offset: u64,
    count: u32,
    stride: u32,
    argument_size: u64,
) -> Result<(), RhiError> {
    let desc = state
        .buffers
        .get(buffer)
        .ok_or(RhiError::InvalidHandle("indirect buffer"))?
        .desc
        .clone();
    if !desc.usage.contains(BufferUsage::INDIRECT) {
        return Err(RhiError::InvalidArgument(
            "buffer is missing INDIRECT usage".to_string(),
        ));
    }
    if !offset.is_multiple_of(4) {
        return Err(RhiError::InvalidArgument(
            "indirect argument offset must be a multiple of 4".to_string(),
        ));
    }
    if count == 0 {
        return Err(RhiError::InvalidArgument(
            "indirect draw count must be greater than zero".to_string(),
        ));
    }
    if u64::from(stride) < argument_size {
        return Err(RhiError::InvalidArgument(format!(
            "indirect draw stride {stride} is smaller than the {argument_size}-byte argument"
        )));
    }
    if !stride.is_multiple_of(4) {
        return Err(RhiError::InvalidArgument(
            "indirect draw stride must be a multiple of 4".to_string(),
        ));
    }
    let spacing = u64::from(count - 1).checked_mul(u64::from(stride));
    let end = spacing
        .and_then(|spacing| offset.checked_add(spacing))
        .and_then(|last| last.checked_add(argument_size))
        .ok_or_else(|| {
            RhiError::InvalidArgument("indirect argument range overflows u64".to_string())
        })?;
    if end > desc.size {
        return Err(RhiError::InvalidArgument(format!(
            "indirect argument range [{offset}, {end}) exceeds buffer size {}",
            desc.size
        )));
    }
    Ok(())
}

fn require_recording(
    state: &DeviceState,
    list: CommandListHandle,
) -> Result<&CommandListResource, RhiError> {
    let command_list = state
        .command_lists
        .get(list)
        .ok_or(RhiError::InvalidHandle("command list"))?;
    if command_list.state != CommandListState::Recording {
        return Err(RhiError::CommandListNotRecording);
    }
    check_recording_thread(command_list)?;
    Ok(command_list)
}

fn require_render_encoder<'a>(
    state: &'a DeviceState,
    list: CommandListHandle,
    command: &'static str,
) -> Result<(&'a CommandListResource, crate::FramebufferHandle), RhiError> {
    let command_list = require_recording(state, list)?;
    match command_list.encoder {
        Some(OpenEncoder::RenderPass { framebuffer }) => Ok((command_list, framebuffer)),
        Some(encoder) => Err(RhiError::InvalidCommandForEncoder {
            encoder: encoder_name(encoder.kind()),
            command,
        }),
        None => Err(RhiError::EncoderNotOpen),
    }
}

fn require_compute_encoder<'a>(
    state: &'a DeviceState,
    list: CommandListHandle,
    command: &'static str,
) -> Result<&'a CommandListResource, RhiError> {
    let command_list = require_recording(state, list)?;
    match command_list.encoder {
        Some(OpenEncoder::Compute) => Ok(command_list),
        Some(encoder) => Err(RhiError::InvalidCommandForEncoder {
            encoder: encoder_name(encoder.kind()),
            command,
        }),
        None => Err(RhiError::EncoderNotOpen),
    }
}

fn require_graphics_or_compute_encoder<'a>(
    state: &'a DeviceState,
    list: CommandListHandle,
    command: &'static str,
) -> Result<&'a CommandListResource, RhiError> {
    let command_list = require_recording(state, list)?;
    match command_list.encoder {
        Some(OpenEncoder::RenderPass { .. } | OpenEncoder::Compute) => Ok(command_list),
        Some(encoder) => Err(RhiError::InvalidCommandForEncoder {
            encoder: encoder_name(encoder.kind()),
            command,
        }),
        None => Err(RhiError::EncoderNotOpen),
    }
}

fn pipeline_layout_for_encoder(
    state: &DeviceState,
    command_list: &CommandListResource,
    encoder: OpenEncoder,
    command: &'static str,
) -> Result<PipelineLayoutHandle, RhiError> {
    match encoder {
        OpenEncoder::RenderPass { .. } => {
            let pipeline = command_list
                .encoder_state
                .graphics_pipeline
                .ok_or_else(|| {
                    RhiError::InvalidArgument(format!("set a graphics pipeline before {command}"))
                })?;
            Ok(state
                .graphics_pipelines
                .get(pipeline)
                .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
                .desc
                .layout)
        }
        OpenEncoder::Compute => {
            let pipeline = command_list.encoder_state.compute_pipeline.ok_or_else(|| {
                RhiError::InvalidArgument(format!("set a compute pipeline before {command}"))
            })?;
            Ok(state
                .compute_pipelines
                .get(pipeline)
                .ok_or(RhiError::InvalidHandle("compute pipeline"))?
                .desc
                .layout)
        }
        OpenEncoder::Transfer => Err(RhiError::InvalidCommandForEncoder {
            encoder: "transfer",
            command,
        }),
    }
}
