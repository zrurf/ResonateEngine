//! Command pools, command lists, and recorded transfer/synchronization commands.

use std::collections::BTreeMap;

use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{BufferHandle, CommandListHandle, CommandPoolHandle, TextureHandle};
use crate::state::{CommandListResource, CommandPoolResource, DeviceState, OpenEncoder};
use crate::sync::{
    Barrier, TextureLayout, array_layer_count, validate_buffer_barrier, validate_texture_barrier,
};
use crate::types::{
    BufferCopy, BufferFill, CommandListState, CommandPoolDesc, EncoderKind, QueueKind,
    RenderPassRecord,
};

impl Device {
    pub fn create_command_pool(
        &self,
        desc: CommandPoolDesc,
    ) -> Result<CommandPoolHandle, RhiError> {
        if !self.supports_queue(desc.queue) {
            return Err(RhiError::UnsupportedQueue(desc.queue));
        }
        let handle = {
            let mut state = self.lock_state();
            state
                .command_pools
                .insert(CommandPoolResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_command_pool(handle, &desc)
        {
            self.lock_state().command_pools.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn command_pool_desc(
        &self,
        handle: CommandPoolHandle,
    ) -> Result<CommandPoolDesc, RhiError> {
        let state = self.lock_state();
        state
            .command_pools
            .get(handle)
            .map(|pool| pool.desc.clone())
            .ok_or(RhiError::InvalidHandle("command pool"))
    }

    pub fn destroy_command_pool(&self, handle: CommandPoolHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state.command_lists.values().any(|list| list.pool == handle) {
                return Err(RhiError::ResourceInUse(
                    "command pool still has command lists",
                ));
            }
            state
                .command_pools
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("command pool"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_command_pool(handle)
        {
            self.lock_state().command_pools.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    /// Reset a command pool after all of its command lists have completed.
    ///
    /// Submitted lists on the null backend complete immediately. Lists that are
    /// still recording or recorded but never submitted block the reset. Existing
    /// list handles remain valid and return to the initial state with their
    /// recorded commands cleared.
    pub fn reset_command_pool(&self, handle: CommandPoolHandle) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            if state.command_pools.get(handle).is_none() {
                return Err(RhiError::InvalidHandle("command pool"));
            }
            if state.command_lists.values().any(|list| {
                list.pool == handle
                    && (list.submitting
                        || matches!(
                            list.state,
                            CommandListState::Recording | CommandListState::Executable
                        ))
            }) {
                return Err(RhiError::ResourceInUse(
                    "command pool still has unfinished command lists",
                ));
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.reset_command_pool(handle)?;
        }
        let mut state = self.lock_state();
        for list in state.command_lists.values_mut() {
            if list.pool == handle {
                list.reset();
            }
        }
        Ok(())
    }

    pub fn create_command_list(
        &self,
        pool: CommandPoolHandle,
    ) -> Result<CommandListHandle, RhiError> {
        let handle = {
            let mut state = self.lock_state();
            if state.command_pools.get(pool).is_none() {
                return Err(RhiError::InvalidHandle("command pool"));
            }
            state.command_lists.insert(CommandListResource::new(pool))
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_command_list(handle, pool)
        {
            self.lock_state().command_lists.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            let list = state
                .command_lists
                .get(handle)
                .ok_or(RhiError::InvalidHandle("command list"))?;
            if list.state == CommandListState::Recording {
                return Err(RhiError::ResourceInUse("command list is still recording"));
            }
            if list.submitting {
                return Err(RhiError::ResourceInUse("command list is being submitted"));
            }
            state
                .command_lists
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("command list"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_command_list(handle)
        {
            self.lock_state().command_lists.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn begin_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            let list = state
                .command_lists
                .get(handle)
                .ok_or(RhiError::InvalidHandle("command list"))?;
            match list.state {
                CommandListState::Initial => {}
                CommandListState::Recording
                | CommandListState::Executable
                | CommandListState::Submitted => return Err(RhiError::CommandListAlreadyUsed),
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.begin_command_list(handle)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(handle)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        list.state = CommandListState::Recording;
        list.recording_thread = Some(std::thread::current().id());
        list.encoder = None;
        Ok(())
    }

    pub fn end_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            let list = state
                .command_lists
                .get(handle)
                .ok_or(RhiError::InvalidHandle("command list"))?;
            match list.state {
                CommandListState::Recording => {
                    check_recording_thread(list)?;
                    if list.encoder.is_some() {
                        return Err(RhiError::EncoderStillOpen);
                    }
                }
                CommandListState::Initial
                | CommandListState::Executable
                | CommandListState::Submitted => return Err(RhiError::CommandListNotRecording),
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.end_command_list(handle)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(handle)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        list.state = CommandListState::Executable;
        list.recording_thread = None;
        Ok(())
    }

    pub fn command_list_state(
        &self,
        handle: CommandListHandle,
    ) -> Result<CommandListState, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.state)
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_encoder(
        &self,
        handle: CommandListHandle,
    ) -> Result<Option<EncoderKind>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.encoder.map(OpenEncoder::kind))
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_copies(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<BufferCopy>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.copies.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_fills(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<BufferFill>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.fills.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_barriers(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<Barrier>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.barriers.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_render_passes(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<RenderPassRecord>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.render_passes.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    pub fn command_list_commands(
        &self,
        handle: CommandListHandle,
    ) -> Result<Vec<crate::RecordedCommand>, RhiError> {
        let state = self.lock_state();
        state
            .command_lists
            .get(handle)
            .map(|list| list.commands.clone())
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    /// Record a buffer-to-buffer copy offset into both buffers.
    pub fn command_copy_buffer(
        &self,
        list: CommandListHandle,
        src: BufferHandle,
        dst: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(&state, list, "copy_buffer", &[EncoderKind::Transfer])?;
        let src_desc = state
            .buffers
            .get(src)
            .ok_or(RhiError::InvalidHandle("source buffer"))?
            .desc
            .clone();
        let dst_desc = state
            .buffers
            .get(dst)
            .ok_or(RhiError::InvalidHandle("destination buffer"))?
            .desc
            .clone();
        if size == 0 {
            return Err(RhiError::InvalidArgument(
                "copy size must be greater than zero".to_string(),
            ));
        }
        if !src_desc.usage.contains(crate::BufferUsage::COPY_SRC) {
            return Err(RhiError::InvalidArgument(
                "source buffer is missing COPY_SRC usage".to_string(),
            ));
        }
        if !dst_desc.usage.contains(crate::BufferUsage::COPY_DST) {
            return Err(RhiError::InvalidArgument(
                "destination buffer is missing COPY_DST usage".to_string(),
            ));
        }
        if src == dst {
            return Err(RhiError::InvalidArgument(
                "overlapping self-copy is not permitted".to_string(),
            ));
        }
        let end = offset.checked_add(size).ok_or(RhiError::CopyOutOfBounds {
            offset,
            end: u64::MAX,
            size: src_desc.size,
        })?;
        if end > src_desc.size {
            return Err(RhiError::CopyOutOfBounds {
                offset,
                end,
                size: src_desc.size,
            });
        }
        if end > dst_desc.size {
            return Err(RhiError::CopyOutOfBounds {
                offset,
                end,
                size: dst_desc.size,
            });
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_copy_buffer(list, src, dst, offset, size)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        list.copies.push(BufferCopy {
            src,
            dst,
            offset,
            size,
        });
        Ok(())
    }

    /// Record a 4-byte-aligned buffer fill command.
    pub fn command_fill_buffer(
        &self,
        list: CommandListHandle,
        dst: BufferHandle,
        offset: u64,
        size: u64,
        data: u32,
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(&state, list, "fill_buffer", &[EncoderKind::Transfer])?;
        let desc = state
            .buffers
            .get(dst)
            .ok_or(RhiError::InvalidHandle("destination buffer"))?
            .desc
            .clone();
        if !desc.usage.contains(crate::BufferUsage::COPY_DST) {
            return Err(RhiError::InvalidArgument(
                "destination buffer is missing COPY_DST usage".to_string(),
            ));
        }
        if size == 0 {
            return Err(RhiError::InvalidArgument(
                "fill size must be greater than zero".to_string(),
            ));
        }
        if !offset.is_multiple_of(4) || !size.is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "buffer fill offset and size must be multiples of 4".to_string(),
            ));
        }
        let end = offset
            .checked_add(size)
            .ok_or_else(|| RhiError::InvalidArgument("fill range overflows u64".to_string()))?;
        if end > desc.size {
            return Err(RhiError::InvalidArgument(format!(
                "fill range [{offset}, {end}) exceeds buffer size {}",
                desc.size
            )));
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_fill_buffer(list, dst, offset, size, data)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        list.fills.push(BufferFill {
            buffer: dst,
            offset,
            size,
            data,
        });
        Ok(())
    }

    /// Record explicit global, buffer, or texture barriers.
    pub fn command_barrier(
        &self,
        list: CommandListHandle,
        barriers: &[Barrier],
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        check_recording_encoder(
            &state,
            list,
            "barrier",
            &[EncoderKind::Compute, EncoderKind::Transfer],
        )?;
        let mut texture_updates: BTreeMap<TextureHandle, Vec<TextureLayout>> = BTreeMap::new();
        for barrier in barriers {
            match barrier {
                Barrier::Global(_) => {}
                Barrier::Buffer(buffers) => {
                    let desc = state
                        .buffers
                        .get(buffers.buffer)
                        .ok_or(RhiError::InvalidHandle("buffer"))?
                        .desc
                        .clone();
                    validate_buffer_barrier(buffers, desc.size)?;
                }
                Barrier::Texture(texture) => {
                    let desc = state
                        .textures
                        .get(texture.texture)
                        .ok_or(RhiError::InvalidHandle("texture"))?
                        .desc
                        .clone();
                    validate_texture_barrier(texture, &desc)?;
                    let layouts = match texture_updates.entry(texture.texture) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let simulated =
                                state.command_lists.get(list).and_then(|command_list| {
                                    command_list
                                        .simulated_layouts
                                        .get(&texture.texture)
                                        .cloned()
                                });
                            let layouts = match simulated {
                                Some(layouts) => layouts,
                                None => state
                                    .textures
                                    .get(texture.texture)
                                    .ok_or(RhiError::InvalidHandle("texture"))?
                                    .layouts
                                    .clone(),
                            };
                            entry.insert(layouts)
                        }
                    };
                    let layers = array_layer_count(&desc);
                    for mip_offset in 0..texture.range.mip_level_count {
                        let mip = texture.range.base_mip_level + mip_offset;
                        for layer_offset in 0..texture.range.array_layer_count {
                            let layer = texture.range.base_array_layer + layer_offset;
                            let index = mip as usize * layers as usize + layer as usize;
                            let current = layouts[index];
                            if self.validation_enabled() && current != texture.layout_before {
                                return Err(RhiError::InvalidResourceState(format!(
                                    "texture barrier expected layout {:?} for mip {mip} layer {layer}, but current layout is {:?}",
                                    texture.layout_before, current
                                )));
                            }
                            layouts[index] = texture.layout_after;
                        }
                    }
                }
            }
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.record_barrier(list, barriers)?;
        }
        let mut state = self.lock_state();
        let list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        for (handle, layouts) in texture_updates {
            list.simulated_layouts.insert(handle, layouts);
        }
        list.barriers.extend_from_slice(barriers);
        Ok(())
    }

    pub(crate) fn start_encoder(
        &self,
        list: CommandListHandle,
        encoder: OpenEncoder,
    ) -> Result<(), RhiError> {
        let mut state = self.lock_state();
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
        if !queue_supports_encoder(queue, encoder.kind()) {
            return Err(RhiError::EncoderUnsupportedForQueue {
                encoder: encoder_name(encoder.kind()),
                queue,
            });
        }
        let command_list = state
            .command_lists
            .get_mut(list)
            .expect("validated command list remains present");
        command_list.encoder_state = crate::state::EncoderState::default();
        command_list.encoder = Some(encoder);
        Ok(())
    }

    pub(crate) fn stop_encoder(
        &self,
        list: CommandListHandle,
        expected: OpenEncoder,
    ) -> Result<(), RhiError> {
        self.stop_encoder_inner(list, expected, false)
    }

    pub(crate) fn force_stop_encoder(
        &self,
        list: CommandListHandle,
        expected: OpenEncoder,
    ) -> Result<(), RhiError> {
        self.stop_encoder_inner(list, expected, true)
    }

    fn stop_encoder_inner(
        &self,
        list: CommandListHandle,
        expected: OpenEncoder,
        force: bool,
    ) -> Result<(), RhiError> {
        let open = {
            let state = self.lock_state();
            let command_list = state
                .command_lists
                .get(list)
                .ok_or(RhiError::InvalidHandle("command list"))?;
            if command_list.state != CommandListState::Recording {
                return Err(RhiError::CommandListNotRecording);
            }
            check_recording_thread(command_list)?;
            match command_list.encoder {
                Some(open) if open == expected => {
                    let unbalanced = if !command_list.encoder_state.active_queries.is_empty() {
                        Some("active queries must be ended before closing the encoder")
                    } else if command_list.encoder_state.debug_label_depth != 0 {
                        Some("debug label scopes must be ended before closing the encoder")
                    } else {
                        None
                    };
                    if let Some(message) = unbalanced
                        && !force
                    {
                        return Err(RhiError::UnbalancedEncoderScope(message.to_string()));
                    }
                    open
                }
                Some(_) => {
                    return Err(RhiError::InvalidArgument(
                        "encoder end does not match the open encoder".to_string(),
                    ));
                }
                None => {
                    return Err(RhiError::InvalidArgument(
                        "no matching encoder is open on the command list".to_string(),
                    ));
                }
            }
        };
        let backend_result = if matches!(open, OpenEncoder::RenderPass { .. })
            && let Some(backend) = &self.backend_device
        {
            backend.end_render_pass(list)
        } else {
            Ok(())
        };
        let mut state = self.lock_state();
        let command_list = state
            .command_lists
            .get_mut(list)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        command_list.encoder = None;
        command_list.encoder_state = crate::state::EncoderState::default();
        backend_result?;
        Ok(())
    }
}

pub(crate) fn check_recording_thread(list: &CommandListResource) -> Result<(), RhiError> {
    if list.recording_thread != Some(std::thread::current().id()) {
        Err(RhiError::CommandListWrongThread)
    } else {
        Ok(())
    }
}

pub(crate) fn check_recording_encoder(
    state: &DeviceState,
    list: CommandListHandle,
    command: &'static str,
    allowed: &[EncoderKind],
) -> Result<(), RhiError> {
    let list = state
        .command_lists
        .get(list)
        .ok_or(RhiError::InvalidHandle("command list"))?;
    if list.state != CommandListState::Recording {
        return Err(RhiError::CommandListNotRecording);
    }
    check_recording_thread(list)?;
    if let Some(encoder) = list.encoder {
        if !allowed.contains(&encoder.kind()) {
            return Err(RhiError::InvalidCommandForEncoder {
                encoder: encoder_name(encoder.kind()),
                command,
            });
        }
        let queue = state
            .command_pools
            .get(list.pool)
            .ok_or(RhiError::InvalidHandle("command pool"))?
            .desc
            .queue;
        if !queue_supports_encoder(queue, encoder.kind()) {
            return Err(RhiError::EncoderUnsupportedForQueue {
                encoder: encoder_name(encoder.kind()),
                queue,
            });
        }
    }
    Ok(())
}

pub(crate) const fn queue_supports_encoder(queue: QueueKind, kind: EncoderKind) -> bool {
    match queue {
        QueueKind::Graphics => true,
        QueueKind::Compute => matches!(kind, EncoderKind::Compute | EncoderKind::Transfer),
        QueueKind::Transfer => matches!(kind, EncoderKind::Transfer),
    }
}

pub(crate) const fn encoder_name(kind: EncoderKind) -> &'static str {
    match kind {
        EncoderKind::RenderPass => "render pass",
        EncoderKind::Compute => "compute",
        EncoderKind::Transfer => "transfer",
    }
}
