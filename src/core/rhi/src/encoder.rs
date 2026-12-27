//! Scoped command encoders that enforce single-open-encoder rules.

use crate::commands::{check_recording_thread, queue_supports_encoder};
use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{
    BindingSetHandle, BufferHandle, CommandListHandle, ComputePipelineHandle, FramebufferHandle,
    GraphicsPipelineHandle, QueryPoolHandle,
};
use crate::pipeline::ShaderStageFlags;
use crate::render_pass::{validate_render_pass_attachment_layouts, validate_render_pass_begin};
use crate::state::OpenEncoder;
use crate::sync::{Barrier, PipelineStage};
use crate::types::RecordedCommand;
use crate::types::{
    BufferTextureCopy, CommandListState, EncoderKind, IndexFormat, Rect2D, RenderPassBeginInfo,
    RenderPassRecord, TextureClear, TextureCopy, TextureResolve, Viewport,
};

/// Active render pass encoder guard.
#[derive(Debug)]
pub struct RenderPassEncoder<'a> {
    device: &'a Device,
    list: CommandListHandle,
    framebuffer: FramebufferHandle,
    finished: bool,
}

impl<'a> RenderPassEncoder<'a> {
    pub fn command_list(&self) -> CommandListHandle {
        self.list
    }

    pub fn framebuffer(&self) -> FramebufferHandle {
        self.framebuffer
    }

    pub fn set_graphics_pipeline(&self, pipeline: GraphicsPipelineHandle) -> Result<(), RhiError> {
        self.device
            .command_set_graphics_pipeline(self.list, pipeline)
    }

    pub fn bind_binding_set(
        &self,
        group: u32,
        set: BindingSetHandle,
        dynamic_offsets: &[u32],
    ) -> Result<(), RhiError> {
        self.device
            .command_bind_binding_set(self.list, group, set, dynamic_offsets)
    }

    pub fn push_constants(
        &self,
        stages: ShaderStageFlags,
        offset: u32,
        data: &[u8],
    ) -> Result<(), RhiError> {
        self.device
            .command_push_constants(self.list, stages, offset, data)
    }

    pub fn set_vertex_buffer(
        &self,
        slot: u32,
        buffer: BufferHandle,
        offset: u64,
    ) -> Result<(), RhiError> {
        self.device
            .command_set_vertex_buffer(self.list, slot, buffer, offset)
    }

    pub fn set_index_buffer(
        &self,
        buffer: BufferHandle,
        offset: u64,
        format: IndexFormat,
    ) -> Result<(), RhiError> {
        self.device
            .command_set_index_buffer(self.list, buffer, offset, format)
    }

    pub fn set_viewport(&self, viewport: Viewport) -> Result<(), RhiError> {
        self.device.command_set_viewport(self.list, viewport)
    }

    pub fn set_scissor(&self, scissor: Rect2D) -> Result<(), RhiError> {
        self.device.command_set_scissor(self.list, scissor)
    }

    pub fn draw(
        &self,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        self.device.command_draw(
            self.list,
            vertex_count,
            instance_count,
            first_vertex,
            first_instance,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_indexed(
        &self,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        self.device.command_draw_indexed(
            self.list,
            index_count,
            instance_count,
            first_index,
            base_vertex,
            first_instance,
        )
    }

    pub fn draw_indirect(&self, buffer: BufferHandle, offset: u64) -> Result<(), RhiError> {
        self.device
            .command_draw_indirect(self.list, buffer, offset, false)
    }

    pub fn draw_indexed_indirect(&self, buffer: BufferHandle, offset: u64) -> Result<(), RhiError> {
        self.device
            .command_draw_indirect(self.list, buffer, offset, true)
    }

    /// Record a contiguous batch of indexed indirect draws from `buffer`.
    ///
    /// Each command is a 20-byte `DrawIndexedIndirectCommand` at
    /// `offset + index * stride`, matching `vkCmdDrawIndexedIndirect`.
    pub fn draw_indexed_indirect_batch(
        &self,
        buffer: BufferHandle,
        offset: u64,
        count: u32,
        stride: u32,
    ) -> Result<(), RhiError> {
        self.device
            .command_draw_indirect_batch(self.list, buffer, offset, count, stride, true)
    }

    pub fn write_timestamp(
        &self,
        pool: QueryPoolHandle,
        query: u32,
        stage: PipelineStage,
    ) -> Result<(), RhiError> {
        self.device
            .command_write_timestamp(self.list, pool, query, stage)
    }

    pub fn begin_query(&self, pool: QueryPoolHandle, query: u32) -> Result<(), RhiError> {
        self.device.command_begin_query(self.list, pool, query)
    }

    pub fn end_query(&self, pool: QueryPoolHandle, query: u32) -> Result<(), RhiError> {
        self.device.command_end_query(self.list, pool, query)
    }

    pub fn begin_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_begin_debug_label(self.list, label)
    }

    pub fn insert_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_insert_debug_label(self.list, label)
    }

    pub fn end_debug_label(&self) -> Result<(), RhiError> {
        self.device.command_end_debug_label(self.list)
    }

    /// Advance to the next subpass of a multi-subpass render pass.
    pub fn next_subpass(&self) -> Result<(), RhiError> {
        self.device.command_next_subpass(self.list)
    }

    /// End the render pass encoder and close its command recording scope.
    pub fn end(mut self) -> Result<(), RhiError> {
        let result = self.device.stop_encoder(
            self.list,
            OpenEncoder::RenderPass {
                framebuffer: self.framebuffer,
            },
        );
        self.finished = true;
        result
    }
}

impl Drop for RenderPassEncoder<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.device.force_stop_encoder(
                self.list,
                OpenEncoder::RenderPass {
                    framebuffer: self.framebuffer,
                },
            );
            self.finished = true;
        }
    }
}

/// Active compute encoder guard.
#[derive(Debug)]
pub struct ComputeEncoder<'a> {
    device: &'a Device,
    list: CommandListHandle,
    finished: bool,
}

impl<'a> ComputeEncoder<'a> {
    pub fn command_list(&self) -> CommandListHandle {
        self.list
    }

    pub fn barrier(&self, barriers: &[Barrier]) -> Result<(), RhiError> {
        self.device.command_barrier(self.list, barriers)
    }

    pub fn set_compute_pipeline(&self, pipeline: ComputePipelineHandle) -> Result<(), RhiError> {
        self.device
            .command_set_compute_pipeline(self.list, pipeline)
    }

    pub fn bind_binding_set(
        &self,
        group: u32,
        set: BindingSetHandle,
        dynamic_offsets: &[u32],
    ) -> Result<(), RhiError> {
        self.device
            .command_bind_binding_set(self.list, group, set, dynamic_offsets)
    }

    pub fn push_constants(
        &self,
        stages: ShaderStageFlags,
        offset: u32,
        data: &[u8],
    ) -> Result<(), RhiError> {
        self.device
            .command_push_constants(self.list, stages, offset, data)
    }

    pub fn dispatch(&self, x: u32, y: u32, z: u32) -> Result<(), RhiError> {
        self.device.command_dispatch(self.list, x, y, z)
    }

    pub fn dispatch_indirect(&self, buffer: BufferHandle, offset: u64) -> Result<(), RhiError> {
        self.device
            .command_dispatch_indirect(self.list, buffer, offset)
    }

    pub fn write_timestamp(
        &self,
        pool: QueryPoolHandle,
        query: u32,
        stage: PipelineStage,
    ) -> Result<(), RhiError> {
        self.device
            .command_write_timestamp(self.list, pool, query, stage)
    }

    pub fn begin_query(&self, pool: QueryPoolHandle, query: u32) -> Result<(), RhiError> {
        self.device.command_begin_query(self.list, pool, query)
    }

    pub fn end_query(&self, pool: QueryPoolHandle, query: u32) -> Result<(), RhiError> {
        self.device.command_end_query(self.list, pool, query)
    }

    pub fn begin_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_begin_debug_label(self.list, label)
    }

    pub fn insert_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_insert_debug_label(self.list, label)
    }

    pub fn end_debug_label(&self) -> Result<(), RhiError> {
        self.device.command_end_debug_label(self.list)
    }

    pub fn end(mut self) -> Result<(), RhiError> {
        let result = self.device.stop_encoder(self.list, OpenEncoder::Compute);
        self.finished = true;
        result
    }
}

impl Drop for ComputeEncoder<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self
                .device
                .force_stop_encoder(self.list, OpenEncoder::Compute);
            self.finished = true;
        }
    }
}

/// Active transfer encoder guard.
#[derive(Debug)]
pub struct TransferEncoder<'a> {
    device: &'a Device,
    list: CommandListHandle,
    finished: bool,
}

impl<'a> TransferEncoder<'a> {
    pub fn command_list(&self) -> CommandListHandle {
        self.list
    }

    pub fn copy_buffer(
        &self,
        src: BufferHandle,
        dst: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        self.device
            .command_copy_buffer(self.list, src, dst, offset, size)
    }

    pub fn fill_buffer(
        &self,
        dst: BufferHandle,
        offset: u64,
        size: u64,
        data: u32,
    ) -> Result<(), RhiError> {
        self.device
            .command_fill_buffer(self.list, dst, offset, size, data)
    }

    pub fn copy_buffer_to_texture(&self, copy: BufferTextureCopy) -> Result<(), RhiError> {
        self.device.command_copy_buffer_to_texture(self.list, copy)
    }

    pub fn copy_texture_to_buffer(&self, copy: BufferTextureCopy) -> Result<(), RhiError> {
        self.device.command_copy_texture_to_buffer(self.list, copy)
    }

    pub fn copy_texture(&self, copy: TextureCopy) -> Result<(), RhiError> {
        self.device.command_copy_texture(self.list, copy)
    }

    pub fn resolve_texture(&self, resolve: TextureResolve) -> Result<(), RhiError> {
        self.device.command_resolve_texture(self.list, resolve)
    }

    pub fn clear_texture(&self, clear: TextureClear) -> Result<(), RhiError> {
        self.device.command_clear_texture(self.list, clear)
    }

    pub fn barrier(&self, barriers: &[Barrier]) -> Result<(), RhiError> {
        self.device.command_barrier(self.list, barriers)
    }

    pub fn write_timestamp(
        &self,
        pool: QueryPoolHandle,
        query: u32,
        stage: PipelineStage,
    ) -> Result<(), RhiError> {
        self.device
            .command_write_timestamp(self.list, pool, query, stage)
    }

    pub fn begin_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_begin_debug_label(self.list, label)
    }

    pub fn insert_debug_label(&self, label: &str) -> Result<(), RhiError> {
        self.device.command_insert_debug_label(self.list, label)
    }

    pub fn end_debug_label(&self) -> Result<(), RhiError> {
        self.device.command_end_debug_label(self.list)
    }

    pub fn end(mut self) -> Result<(), RhiError> {
        let result = self.device.stop_encoder(self.list, OpenEncoder::Transfer);
        self.finished = true;
        result
    }
}

impl Drop for TransferEncoder<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self
                .device
                .force_stop_encoder(self.list, OpenEncoder::Transfer);
            self.finished = true;
        }
    }
}

impl Device {
    pub(crate) fn command_next_subpass(&self, list: CommandListHandle) -> Result<(), RhiError> {
        let state = self.lock_state();
        let command_list = state
            .command_lists
            .get(list)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        if command_list.state != crate::CommandListState::Recording {
            return Err(RhiError::CommandListNotRecording);
        }
        check_recording_thread(command_list)?;
        let framebuffer = match command_list.encoder {
            Some(OpenEncoder::RenderPass { framebuffer }) => framebuffer,
            None => return Err(RhiError::EncoderNotOpen),
            Some(other) => {
                return Err(RhiError::InvalidCommandForEncoder {
                    encoder: crate::commands::encoder_name(other.kind()),
                    command: "next_subpass",
                });
            }
        };
        let render_pass = state
            .framebuffers
            .get(framebuffer)
            .ok_or(RhiError::InvalidHandle("framebuffer"))?
            .desc
            .render_pass;
        let subpass_count = state
            .render_passes
            .get(render_pass)
            .ok_or(RhiError::InvalidHandle("render pass"))?
            .desc
            .subpass_count;
        let current = command_list.encoder_state.subpass;
        let next = current
            .checked_add(1)
            .ok_or_else(|| RhiError::InvalidArgument("subpass index overflows u32".to_string()))?;
        if next >= subpass_count {
            return Err(RhiError::InvalidArgument(format!(
                "render pass has {subpass_count} subpasses; cannot advance to subpass {next}"
            )));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.next_subpass(list)?;
        }
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state.subpass = next;
        command_list.encoder_state.graphics_pipeline = None;
        command_list.encoder_state.compute_pipeline = None;
        command_list.encoder_state.bound_sets = std::array::from_fn(|_| None);
        command_list
            .commands
            .push(RecordedCommand::NextSubpass(next));
        Ok(())
    }
}

impl Device {
    /// Begin a render pass encoder on a recording command list.
    pub fn begin_render_pass(
        &self,
        list: CommandListHandle,
        info: RenderPassBeginInfo,
    ) -> Result<RenderPassEncoder<'_>, RhiError> {
        {
            let state = self.lock_state();
            let pool = {
                let command_list = state
                    .command_lists
                    .get(list)
                    .ok_or(RhiError::InvalidHandle("command list"))?;
                if command_list.state != CommandListState::Recording {
                    return Err(RhiError::CommandListNotRecording);
                }
                check_recording_thread(command_list)?;
                if command_list.encoder.is_some() {
                    return Err(RhiError::EncoderAlreadyOpen);
                }
                command_list.pool
            };
            let queue = state
                .command_pools
                .get(pool)
                .ok_or(RhiError::InvalidHandle("command pool"))?
                .desc
                .queue;
            if !queue_supports_encoder(queue, EncoderKind::RenderPass) {
                return Err(RhiError::EncoderUnsupportedForQueue {
                    encoder: "render pass",
                    queue,
                });
            }
            validate_render_pass_begin(&state, &info)?;
            if self.validation_enabled() {
                validate_render_pass_attachment_layouts(&state, list, info.framebuffer)?;
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.begin_render_pass(list, &info)?;
        }
        let framebuffer = info.framebuffer;
        let record = RenderPassRecord {
            framebuffer,
            render_area: info.render_area,
            clear_colors: info.clear_colors,
            clear_depth_stencil: info.clear_depth_stencil,
        };
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder = Some(OpenEncoder::RenderPass { framebuffer });
        command_list.encoder_state = crate::state::EncoderState::default();
        command_list.render_passes.push(record);
        drop(state);
        Ok(RenderPassEncoder {
            device: self,
            list,
            framebuffer,
            finished: false,
        })
    }

    /// Begin a compute encoder on a recording command list.
    pub fn begin_compute_encoder(
        &self,
        list: CommandListHandle,
    ) -> Result<ComputeEncoder<'_>, RhiError> {
        self.start_encoder(list, OpenEncoder::Compute)?;
        Ok(ComputeEncoder {
            device: self,
            list,
            finished: false,
        })
    }

    /// Begin a transfer encoder on a recording command list.
    pub fn begin_transfer_encoder(
        &self,
        list: CommandListHandle,
    ) -> Result<TransferEncoder<'_>, RhiError> {
        self.start_encoder(list, OpenEncoder::Transfer)?;
        Ok(TransferEncoder {
            device: self,
            list,
            finished: false,
        })
    }
}
