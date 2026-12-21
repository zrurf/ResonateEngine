//! RHI instance/device objects and the headless validation backend.

use parking_lot::{Mutex, MutexGuard};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::backend::{BackendDevice, BackendInstance};
use crate::error::{BackendKind, RhiError};
use crate::handles::{
    BufferHandle, CommandListHandle, FenceHandle, QueryPoolHandle, QueueHandle, TextureHandle,
    TextureViewHandle,
};
use crate::state::{BufferResource, DeviceState, FenceResource, QueueResource, TextureResource};
use crate::sync::{Barrier, TextureLayout, array_layer_count};
use crate::types::{
    AdapterInfo, BufferDesc, DeviceCaps, DeviceDesc, DeviceType, FenceSignal, FenceWait,
    InstanceDesc, MemoryInfo, MemoryKind, QueueKind, RecordedCommand, SubmissionIndex, SubmitInfo,
    TextureDesc, TextureDimension,
};

/// RHI entry point enumerating adapters for one backend.
#[derive(Debug)]
pub struct Instance {
    backend: BackendKind,
    adapters: Vec<AdapterInfo>,
    backend_instance: Option<Arc<dyn BackendInstance>>,
}

impl Instance {
    pub fn new(desc: InstanceDesc) -> Result<Self, RhiError> {
        match desc.backend {
            BackendKind::Null => Ok(Self {
                backend: BackendKind::Null,
                adapters: vec![AdapterInfo {
                    backend: BackendKind::Null,
                    name: "Resonate Null Device".to_string(),
                    device_type: DeviceType::Cpu,
                    vendor_id: 0,
                    device_id: 0,
                    caps: DeviceCaps::null(),
                }],
                backend_instance: None,
            }),
            other => {
                let backend = crate::backend::create_backend_instance(&desc)?
                    .ok_or(RhiError::UnsupportedBackend(other))?;
                Ok(Self {
                    backend: other,
                    adapters: backend.adapters().to_vec(),
                    backend_instance: Some(backend),
                })
            }
        }
    }

    pub fn backend(&self) -> BackendKind {
        self.backend
    }

    pub fn adapters(&self) -> &[AdapterInfo] {
        &self.adapters
    }

    /// Access the registered native backend instance, when one is present.
    pub fn backend_instance(&self) -> Option<&Arc<dyn BackendInstance>> {
        self.backend_instance.as_ref()
    }

    pub fn create_device(
        &self,
        adapter_index: usize,
        desc: DeviceDesc,
    ) -> Result<Device, RhiError> {
        let adapter = self.adapters.get(adapter_index).ok_or({
            RhiError::AdapterNotFound {
                index: adapter_index,
                count: self.adapters.len(),
            }
        })?;
        let backend_device = match &self.backend_instance {
            Some(backend) => Some(backend.create_device(adapter_index, desc.clone())?),
            None => None,
        };
        Ok(Device {
            backend: self.backend,
            caps: adapter.caps,
            validation: desc.enable_validation,
            state: Mutex::new(DeviceState {
                next_submission: 1,
                ..DeviceState::default()
            }),
            backend_device,
        })
    }
}

/// RHI device owning resources, command pools, and capability snapshot.
pub struct Device {
    backend: BackendKind,
    caps: DeviceCaps,
    validation: bool,
    pub(crate) state: Mutex<DeviceState>,
    pub(crate) backend_device: Option<Arc<dyn BackendDevice>>,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("backend", &self.backend)
            .field("caps", &self.caps)
            .field("validation", &self.validation)
            .field("has_backend_device", &self.backend_device.is_some())
            .finish_non_exhaustive()
    }
}

impl Device {
    pub(crate) fn lock_state(&self) -> MutexGuard<'_, DeviceState> {
        self.state.lock()
    }

    pub fn backend(&self) -> BackendKind {
        self.backend
    }

    pub fn caps(&self) -> DeviceCaps {
        self.caps
    }

    pub fn validation_enabled(&self) -> bool {
        self.validation
    }

    /// Access the registered native backend device, when one is present.
    pub fn backend_device(&self) -> Option<&Arc<dyn BackendDevice>> {
        self.backend_device.as_ref()
    }

    /// Query device memory allocation statistics and heap budget information.
    ///
    /// Native backends report their own allocation accounting and heap
    /// budgets; backends without a query implementation fall back to a
    /// conservative estimate derived from live core resources.
    pub fn memory_info(&self) -> Result<MemoryInfo, RhiError> {
        if let Some(backend) = &self.backend_device
            && let Some(info) = backend.memory_info()?
        {
            return Ok(info);
        }
        let state = self.lock_state();
        let mut allocation_count = 0u64;
        let mut allocated_bytes = 0u64;
        let mut mapped_bytes = 0u64;
        for buffer in state.buffers.values() {
            allocation_count = allocation_count.saturating_add(1);
            allocated_bytes = allocated_bytes.saturating_add(buffer.desc.size);
            if buffer.mapped {
                mapped_bytes = mapped_bytes.saturating_add(buffer.desc.size);
            }
        }
        for texture in state.textures.values() {
            if texture.swapchain_owned {
                continue;
            }
            allocation_count = allocation_count.saturating_add(1);
            allocated_bytes = allocated_bytes.saturating_add(estimate_texture_bytes(&texture.desc));
        }
        Ok(MemoryInfo {
            allocation_count,
            allocated_bytes,
            mapped_bytes,
            heaps: Vec::new(),
        })
    }

    pub fn supports_queue(&self, kind: QueueKind) -> bool {
        self.caps.queue_support.supports(kind)
    }

    pub fn create_buffer(&self, desc: BufferDesc) -> Result<BufferHandle, RhiError> {
        validate_buffer_desc(&self.caps, &desc)?;
        let host_data = if self.backend_device.is_none() && desc.memory != MemoryKind::DeviceLocal {
            let size = usize::try_from(desc.size).map_err(|_| {
                RhiError::InvalidArgument(format!(
                    "buffer size {} does not fit host address space",
                    desc.size
                ))
            })?;
            Some(vec![0u8; size])
        } else {
            None
        };
        let mut state = self.lock_state();
        let handle = state.buffers.insert(BufferResource {
            desc: desc.clone(),
            mapped: false,
            host_data,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_buffer(handle, &desc)
        {
            state.buffers.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_buffer(&self, handle: BufferHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state
            .buffers
            .get(handle)
            .is_some_and(|buffer| buffer.mapped)
        {
            return Err(RhiError::ResourceInUse("buffer is still mapped"));
        }
        if state.binding_sets.values().any(|set| {
            set.writes
                .values()
                .any(|resource| resource.references_buffer(handle))
        }) {
            return Err(RhiError::ResourceInUse(
                "buffer is still referenced by a binding set",
            ));
        }
        if state.buffers.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("buffer"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_buffer(handle)?;
        }
        state
            .buffers
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("buffer"))
    }

    pub fn buffer_desc(&self, handle: BufferHandle) -> Result<BufferDesc, RhiError> {
        let state = self.lock_state();
        state
            .buffers
            .get(handle)
            .map(|buffer| buffer.desc.clone())
            .ok_or(RhiError::InvalidHandle("buffer"))
    }

    pub fn create_texture(&self, desc: TextureDesc) -> Result<TextureHandle, RhiError> {
        validate_texture_desc(&self.caps, &desc)?;
        let subresources =
            desc.mip_levels as usize * crate::sync::array_layer_count(&desc) as usize;
        let layouts = vec![desc.initial_state.layout; subresources];
        let mut state = self.lock_state();
        let handle = state.textures.insert(TextureResource {
            desc: desc.clone(),
            layouts,
            swapchain_owned: false,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_texture(handle, &desc)
        {
            state.textures.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_texture(&self, handle: TextureHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state
            .textures
            .get(handle)
            .ok_or(RhiError::InvalidHandle("texture"))?
            .swapchain_owned
        {
            return Err(RhiError::ResourceInUse(
                "swapchain-owned textures cannot be destroyed directly",
            ));
        }
        if state
            .texture_views
            .values()
            .any(|view| view.desc.texture == handle)
        {
            return Err(RhiError::ResourceInUse("texture still has texture views"));
        }
        if state.textures.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("texture"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_texture(handle)?;
        }
        state
            .textures
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("texture"))
    }

    pub fn texture_desc(&self, handle: TextureHandle) -> Result<TextureDesc, RhiError> {
        let state = self.lock_state();
        state
            .textures
            .get(handle)
            .map(|texture| texture.desc.clone())
            .ok_or(RhiError::InvalidHandle("texture"))
    }

    /// Current per-subresource layouts of a texture, indexed by
    /// `mip * array_layers + layer`. Useful for frame-boundary validation and
    /// backend lowering when resources persist across frames.
    pub fn texture_layouts(&self, handle: TextureHandle) -> Result<Vec<TextureLayout>, RhiError> {
        let state = self.lock_state();
        state
            .textures
            .get(handle)
            .map(|texture| texture.layouts.clone())
            .ok_or(RhiError::InvalidHandle("texture"))
    }

    pub fn texture_view_format(
        &self,
        handle: TextureViewHandle,
    ) -> Result<crate::TextureFormat, RhiError> {
        let state = self.lock_state();
        state
            .texture_views
            .get(handle)
            .map(|view| view.format)
            .ok_or(RhiError::InvalidHandle("texture view"))
    }

    pub fn create_queue(&self, kind: QueueKind) -> Result<QueueHandle, RhiError> {
        if !self.supports_queue(kind) {
            return Err(RhiError::UnsupportedQueue(kind));
        }
        let mut state = self.lock_state();
        let handle = state.queues.insert(QueueResource { kind });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_queue(handle, kind)
        {
            state.queues.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_queue(&self, handle: QueueHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state.queues.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("queue"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_queue(handle)?;
        }
        state
            .queues
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("queue"))
    }

    pub fn queue_kind(&self, handle: QueueHandle) -> Result<QueueKind, RhiError> {
        let state = self.lock_state();
        state
            .queue_kind(handle)
            .ok_or(RhiError::InvalidHandle("queue"))
    }

    pub fn create_fence(&self) -> Result<FenceHandle, RhiError> {
        let mut state = self.lock_state();
        let handle = state.fences.insert(FenceResource {
            timeline: false,
            signaled: false,
            value: 0,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_fence(handle, false, 0)
        {
            state.fences.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    /// Create a timeline fence initialized to `initial_value`.
    pub fn create_timeline_fence(&self, initial_value: u64) -> Result<FenceHandle, RhiError> {
        if !self.caps.features.timeline_semaphores {
            return Err(RhiError::UnsupportedFeature {
                feature: "timeline semaphores",
            });
        }
        let mut state = self.lock_state();
        let handle = state.fences.insert(FenceResource {
            timeline: true,
            signaled: false,
            value: initial_value,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_fence(handle, true, initial_value)
        {
            state.fences.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_fence(&self, handle: FenceHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state.fences.get(handle).is_none() {
            return Err(RhiError::InvalidHandle("fence"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_fence(handle)?;
        }
        state
            .fences
            .remove(handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("fence"))
    }

    /// Convenience query: binary fences report whether they are signaled;
    /// timeline fences report whether any non-zero value has completed.
    pub fn fence_signaled(&self, handle: FenceHandle) -> Result<bool, RhiError> {
        let (timeline, signaled, value) = {
            let state = self.lock_state();
            let fence = state
                .fences
                .get(handle)
                .ok_or(RhiError::InvalidHandle("fence"))?;
            (fence.timeline, fence.signaled, fence.value)
        };
        if let Some(backend) = &self.backend_device {
            return backend.fence_signaled(handle);
        }
        Ok(if timeline { value > 0 } else { signaled })
    }

    /// Completed value of a fence (binary fences report 0 or 1).
    pub fn fence_value(&self, handle: FenceHandle) -> Result<u64, RhiError> {
        let value = {
            let state = self.lock_state();
            state
                .fences
                .get(handle)
                .ok_or(RhiError::InvalidHandle("fence"))?
                .value
        };
        if let Some(backend) = &self.backend_device {
            return backend.fence_value(handle);
        }
        Ok(value)
    }

    /// Check whether a fence has reached `value`.
    ///
    /// The null backend completes submissions immediately, so waiting for an
    /// unsatisfied future value reports [`RhiError::FenceNotSignaled`].
    pub fn wait_fence(&self, handle: FenceHandle, value: u64) -> Result<(), RhiError> {
        let (timeline, signaled, completed) = {
            let state = self.lock_state();
            let fence = state
                .fences
                .get(handle)
                .ok_or(RhiError::InvalidHandle("fence"))?;
            (fence.timeline, fence.signaled, fence.value)
        };
        if timeline {
            if value > completed {
                return Err(RhiError::FenceNotSignaled {
                    requested: value,
                    completed,
                });
            }
            if let Some(backend) = &self.backend_device {
                return backend.wait_fence(handle, value);
            }
            Ok(())
        } else {
            if value > 1 {
                return Err(RhiError::InvalidArgument(
                    "binary fence wait value must be 0 or 1".to_string(),
                ));
            }
            if value == 1 && !signaled {
                return Err(RhiError::FenceNotSignaled {
                    requested: value,
                    completed: 0,
                });
            }
            if let Some(backend) = &self.backend_device {
                return backend.wait_fence(handle, value);
            }
            if value == 0 || signaled {
                Ok(())
            } else {
                Err(RhiError::FenceNotSignaled {
                    requested: value,
                    completed: 0,
                })
            }
        }
    }

    /// Reset a binary fence to unsignaled for reuse.
    pub fn reset_fence(&self, handle: FenceHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        {
            let fence = state
                .fences
                .get(handle)
                .ok_or(RhiError::InvalidHandle("fence"))?;
            if fence.timeline {
                return Err(RhiError::InvalidArgument(
                    "timeline fences cannot be reset; signal a higher value instead".to_string(),
                ));
            }
        }
        if let Some(backend) = &self.backend_device {
            backend.reset_fence(handle)?;
        }
        let fence = state
            .fences
            .get_mut(handle)
            .expect("validated fence remains present");
        fence.signaled = false;
        fence.value = 0;
        Ok(())
    }

    /// Submit executable command lists and optionally signal a binary fence.
    ///
    /// Legacy wrapper around [`Device::submit_with_info`]. The fence must be a
    /// binary fence created by [`Device::create_fence`].
    pub fn submit(
        &self,
        queue: QueueHandle,
        lists: &[crate::CommandListHandle],
        fence: Option<FenceHandle>,
    ) -> Result<SubmissionIndex, RhiError> {
        if let Some(fence) = fence {
            let state = self.lock_state();
            let resource = state
                .fences
                .get(fence)
                .ok_or(RhiError::InvalidHandle("fence"))?;
            if resource.timeline {
                return Err(RhiError::InvalidArgument(
                    "submit with a bare fence handle requires a binary fence; use submit_with_info for timeline values"
                        .to_string(),
                ));
            }
        }
        self.submit_with_info(SubmitInfo {
            queue,
            command_lists: lists.to_vec(),
            waits: Vec::new(),
            signal: fence.map(|fence| FenceSignal { fence, value: 1 }),
            presentation: None,
        })
    }

    /// Submit command lists with explicit fence waits and an optional signal.
    ///
    /// On the null backend submission completes immediately; waits must already
    /// be satisfied and signaled fence values become the completed values.
    pub fn submit_with_info(&self, info: SubmitInfo) -> Result<SubmissionIndex, RhiError> {
        let mut state = self.lock_state();
        let queue_kind = state
            .queue_kind(info.queue)
            .ok_or(RhiError::InvalidHandle("queue"))?;

        for wait in &info.waits {
            validate_fence_wait(&state, wait)?;
        }
        if let Some(signal) = info.signal {
            validate_fence_signal(&state, signal)?;
        }
        if let Some(presentation) = info.presentation {
            if queue_kind != QueueKind::Graphics {
                return Err(RhiError::InvalidArgument(
                    "presentation submission requires a graphics queue".to_string(),
                ));
            }
            let swapchain = state
                .swapchains
                .get(presentation.swapchain)
                .ok_or(RhiError::InvalidHandle("swapchain"))?;
            if swapchain.acquired.is_none() {
                return Err(RhiError::InvalidArgument(
                    "presentation submission requires an acquired swapchain image".to_string(),
                ));
            }
            if !presentation.wait_for_acquire && !presentation.signal_present_ready {
                return Err(RhiError::InvalidArgument(
                    "presentation submission must wait for acquisition or signal present readiness"
                        .to_string(),
                ));
            }
        }

        let mut seen = BTreeSet::new();
        for &list in &info.command_lists {
            if !seen.insert(list) {
                return Err(RhiError::InvalidArgument(
                    "command list appears more than once in submission".to_string(),
                ));
            }
            let resource = state
                .command_lists
                .get(list)
                .ok_or(RhiError::InvalidHandle("command list"))?;
            match resource.state {
                crate::CommandListState::Executable => {}
                crate::CommandListState::Submitted => {
                    return Err(RhiError::CommandListAlreadyUsed);
                }
                crate::CommandListState::Initial | crate::CommandListState::Recording => {
                    return Err(RhiError::CommandListNotExecutable);
                }
            }
            let pool_queue = state
                .command_pools
                .get(resource.pool)
                .ok_or(RhiError::InvalidHandle("command pool"))?
                .desc
                .queue;
            if pool_queue != queue_kind {
                return Err(RhiError::InvalidArgument(format!(
                    "command pool queue {pool_queue:?} does not match submission queue {queue_kind:?}"
                )));
            }
        }

        let query_ops = collect_query_submit_ops(&state, &info.command_lists)?;
        let staged_layouts = stage_submitted_texture_layouts(&state, &info.command_lists)?;
        if let Some(backend) = &self.backend_device {
            backend.submit(&info)?;
        }
        for (handle, layouts) in staged_layouts {
            state
                .textures
                .get_mut(handle)
                .expect("validated texture remains present")
                .layouts = layouts;
        }
        if self.backend_device.is_none() {
            apply_query_submit_ops(&mut state, &query_ops);
        }
        for &list in &info.command_lists {
            let resource = state
                .command_lists
                .get_mut(list)
                .expect("validated command list remains present");
            resource.state = crate::CommandListState::Submitted;
            resource.simulated_layouts.clear();
        }
        if let Some(signal) = info.signal {
            let fence = state
                .fences
                .get_mut(signal.fence)
                .expect("validated fence remains present");
            if fence.timeline {
                fence.value = signal.value;
            } else {
                fence.signaled = true;
                fence.value = 1;
            }
        }
        let index = state.next_submission;
        state.next_submission = state.next_submission.saturating_add(1);
        Ok(SubmissionIndex(index))
    }
}

enum QuerySubmitOp {
    Timestamp { pool: QueryPoolHandle, query: u32 },
    EndQuery { pool: QueryPoolHandle, query: u32 },
}

fn stage_submitted_texture_layouts(
    state: &DeviceState,
    lists: &[CommandListHandle],
) -> Result<BTreeMap<TextureHandle, Vec<TextureLayout>>, RhiError> {
    let mut staged: BTreeMap<TextureHandle, Vec<TextureLayout>> = BTreeMap::new();
    for &list in lists {
        let list = state
            .command_lists
            .get(list)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        for barrier in &list.barriers {
            let Barrier::Texture(barrier) = barrier else {
                continue;
            };
            let texture = state
                .textures
                .get(barrier.texture)
                .ok_or(RhiError::InvalidHandle("texture"))?;
            let layers = array_layer_count(&texture.desc);
            let layouts = staged
                .entry(barrier.texture)
                .or_insert_with(|| texture.layouts.clone());
            for mip_offset in 0..barrier.range.mip_level_count {
                let mip = barrier.range.base_mip_level + mip_offset;
                for layer_offset in 0..barrier.range.array_layer_count {
                    let layer = barrier.range.base_array_layer + layer_offset;
                    let index = mip as usize * layers as usize + layer as usize;
                    let current = layouts[index];
                    if current != barrier.layout_before {
                        return Err(RhiError::InvalidResourceState(format!(
                            "submitted texture barrier expected layout {:?} for mip {mip} layer {layer}, but current layout is {:?}",
                            barrier.layout_before, current
                        )));
                    }
                    layouts[index] = barrier.layout_after;
                }
            }
        }
    }
    Ok(staged)
}

fn collect_query_submit_ops(
    state: &DeviceState,
    lists: &[CommandListHandle],
) -> Result<Vec<QuerySubmitOp>, RhiError> {
    let mut ops = Vec::new();
    for &list in lists {
        let commands = &state
            .command_lists
            .get(list)
            .ok_or(RhiError::InvalidHandle("command list"))?
            .commands;
        for command in commands {
            match command {
                RecordedCommand::WriteTimestamp { pool, query, .. } => {
                    validate_submitted_query(state, *pool, *query)?;
                    ops.push(QuerySubmitOp::Timestamp {
                        pool: *pool,
                        query: *query,
                    });
                }
                RecordedCommand::BeginQuery { pool, query }
                | RecordedCommand::EndQuery { pool, query } => {
                    validate_submitted_query(state, *pool, *query)?;
                    if matches!(command, RecordedCommand::EndQuery { .. }) {
                        ops.push(QuerySubmitOp::EndQuery {
                            pool: *pool,
                            query: *query,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    Ok(ops)
}

fn validate_submitted_query(
    state: &DeviceState,
    pool: QueryPoolHandle,
    query: u32,
) -> Result<(), RhiError> {
    let resource = state
        .query_pools
        .get(pool)
        .ok_or(RhiError::InvalidHandle("query pool"))?;
    if query >= resource.desc.count {
        return Err(RhiError::InvalidArgument(format!(
            "query index {query} exceeds query pool count {}",
            resource.desc.count
        )));
    }
    Ok(())
}

fn apply_query_submit_ops(state: &mut DeviceState, ops: &[QuerySubmitOp]) {
    for op in ops {
        match *op {
            QuerySubmitOp::Timestamp { pool, query } => {
                let resource = state
                    .query_pools
                    .get_mut(pool)
                    .expect("validated query pool remains present");
                let value = resource.next_timestamp;
                resource.next_timestamp = resource.next_timestamp.saturating_add(1);
                resource.results[query as usize] = Some(value);
            }
            QuerySubmitOp::EndQuery { pool, query } => {
                let resource = state
                    .query_pools
                    .get_mut(pool)
                    .expect("validated query pool remains present");
                resource.results[query as usize] = Some(0);
            }
        }
    }
}

fn validate_fence_wait(state: &DeviceState, wait: &FenceWait) -> Result<(), RhiError> {
    let fence = state
        .fences
        .get(wait.fence)
        .ok_or(RhiError::InvalidHandle("fence"))?;
    if fence.timeline {
        if wait.value > fence.value {
            return Err(RhiError::FenceNotSignaled {
                requested: wait.value,
                completed: fence.value,
            });
        }
    } else {
        if wait.value > 1 {
            return Err(RhiError::InvalidArgument(
                "binary fence wait value must be 0 or 1".to_string(),
            ));
        }
        if wait.value == 1 && !fence.signaled {
            return Err(RhiError::FenceNotSignaled {
                requested: 1,
                completed: 0,
            });
        }
    }
    Ok(())
}

fn validate_fence_signal(state: &DeviceState, signal: FenceSignal) -> Result<(), RhiError> {
    let fence = state
        .fences
        .get(signal.fence)
        .ok_or(RhiError::InvalidHandle("fence"))?;
    if fence.timeline {
        if signal.value == 0 || signal.value <= fence.value {
            return Err(RhiError::InvalidArgument(format!(
                "timeline fence signal value {} must be greater than completed value {}",
                signal.value, fence.value
            )));
        }
    } else if signal.value != 1 {
        return Err(RhiError::InvalidArgument(
            "binary fence signal value must be 1".to_string(),
        ));
    } else if fence.signaled {
        return Err(RhiError::InvalidArgument(
            "binary fence is already signaled; reset it before reuse".to_string(),
        ));
    }
    Ok(())
}

fn validate_buffer_desc(caps: &DeviceCaps, desc: &BufferDesc) -> Result<(), RhiError> {
    if desc.size == 0 {
        return Err(RhiError::InvalidArgument(
            "buffer size must be greater than zero".to_string(),
        ));
    }
    if desc.size > caps.limits.max_buffer_size {
        return Err(RhiError::InvalidArgument(format!(
            "buffer size {} exceeds device limit {}",
            desc.size, caps.limits.max_buffer_size
        )));
    }
    if desc.usage.is_empty() {
        return Err(RhiError::InvalidArgument(
            "buffer usage must not be empty".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_texture_desc(caps: &DeviceCaps, desc: &TextureDesc) -> Result<(), RhiError> {
    if desc.usage.is_empty() {
        return Err(RhiError::InvalidArgument(
            "texture usage must not be empty".to_string(),
        ));
    }
    if desc.width == 0 || desc.height == 0 || desc.depth_or_layers == 0 {
        return Err(RhiError::InvalidArgument(
            "texture dimensions must be greater than zero".to_string(),
        ));
    }
    if desc.width > caps.limits.max_texture_2d_size || desc.height > caps.limits.max_texture_2d_size
    {
        return Err(RhiError::InvalidArgument(format!(
            "texture extent {}x{} exceeds device limit {}",
            desc.width, desc.height, caps.limits.max_texture_2d_size
        )));
    }
    if desc.dimension == TextureDimension::D1 && desc.height != 1 {
        return Err(RhiError::InvalidArgument(
            "1D texture height must be 1".to_string(),
        ));
    }
    if desc.mip_levels == 0 {
        return Err(RhiError::InvalidArgument(
            "texture mip levels must be at least 1".to_string(),
        ));
    }
    let largest = desc
        .width
        .max(desc.height)
        .max(if desc.dimension == TextureDimension::D3 {
            desc.depth_or_layers
        } else {
            1
        });
    let max_mips = 32 - largest.leading_zeros();
    if desc.mip_levels > max_mips {
        return Err(RhiError::InvalidArgument(format!(
            "texture mip level count {} exceeds maximum {max_mips} for extent {largest}",
            desc.mip_levels
        )));
    }
    if !matches!(desc.sample_count, 1 | 2 | 4 | 8) {
        return Err(RhiError::InvalidArgument(format!(
            "unsupported texture sample count {}",
            desc.sample_count
        )));
    }
    if desc.sample_count > 1 && desc.mip_levels != 1 {
        return Err(RhiError::InvalidArgument(
            "multisampled textures must have one mip level".to_string(),
        ));
    }
    if desc.format.is_depth_stencil() && desc.usage.contains(crate::TextureUsage::COLOR_ATTACHMENT)
    {
        return Err(RhiError::InvalidArgument(
            "depth/stencil format cannot be used as a color attachment".to_string(),
        ));
    }
    if desc.format.is_depth_stencil() && desc.usage.contains(crate::TextureUsage::STORAGE) {
        return Err(RhiError::InvalidArgument(
            "depth/stencil format cannot be used as a storage texture".to_string(),
        ));
    }
    if !desc.format.is_depth_stencil()
        && desc
            .usage
            .contains(crate::TextureUsage::DEPTH_STENCIL_ATTACHMENT)
    {
        return Err(RhiError::InvalidArgument(
            "color format cannot be used as a depth/stencil attachment".to_string(),
        ));
    }
    if desc.sample_count > 1 {
        if desc.dimension != TextureDimension::D2 {
            return Err(RhiError::InvalidArgument(
                "multisampled textures must be 2D".to_string(),
            ));
        }
        if desc.usage.contains(crate::TextureUsage::STORAGE) {
            return Err(RhiError::InvalidArgument(
                "multisampled textures cannot use STORAGE usage".to_string(),
            ));
        }
    }
    if desc.dimension == TextureDimension::D3 {
        if desc.depth_or_layers > caps.limits.max_texture_2d_size {
            return Err(RhiError::InvalidArgument(format!(
                "3D texture depth {} exceeds device limit {}",
                desc.depth_or_layers, caps.limits.max_texture_2d_size
            )));
        }
    } else if desc.depth_or_layers > caps.limits.max_texture_array_layers {
        return Err(RhiError::InvalidArgument(format!(
            "texture array layer count {} exceeds device limit {}",
            desc.depth_or_layers, caps.limits.max_texture_array_layers
        )));
    }
    Ok(())
}

fn estimate_texture_bytes(desc: &TextureDesc) -> u64 {
    let bpp = u64::from(desc.format.bytes_per_pixel());
    let layers = if desc.dimension == TextureDimension::D3 {
        1
    } else {
        u64::from(desc.depth_or_layers)
    };
    let samples = u64::from(desc.sample_count.max(1));
    let mut total = 0u64;
    for mip in 0..desc.mip_levels {
        let width = u64::from((desc.width >> mip).max(1));
        let height = u64::from((desc.height >> mip).max(1));
        let depth = if desc.dimension == TextureDimension::D3 {
            u64::from((desc.depth_or_layers >> mip).max(1))
        } else {
            1
        };
        total = total.saturating_add(width.saturating_mul(height).saturating_mul(depth));
    }
    total
        .saturating_mul(bpp)
        .saturating_mul(layers)
        .saturating_mul(samples)
}
