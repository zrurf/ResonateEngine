//! Null/RHI command recording driver for compiled RenderGraph plans.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use crate::graph::{
    AttachmentRole, DependencyReason, ExecutionPlan, PassId, PassKind, QueueKind,
    QueueSubmissionPlan, QueueWorkItem, RenderGraph, RenderPassSubpassDependency, ResolutionPlan,
    ResourceAccess, ResourceId, ResourceKind,
};
use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferBarrier, ClearColorValue, ClearDepthStencilValue,
    CommandListHandle, CommandPoolDesc, CommandPoolHandle, ComputeEncoder,
    DepthStencilAttachmentDesc, Device, FenceHandle, FenceSignal, FenceWait, FramebufferAttachment,
    FramebufferDesc, FramebufferHandle, InputAttachmentDesc, PipelineStage, PresentationSubmit,
    QueryPoolHandle, QueueHandle, Rect2D, RenderPassBeginInfo, RenderPassDesc, RenderPassEncoder,
    RenderPassHandle, ResolveAttachmentDesc, RhiError, SubmissionIndex, SubmitInfo,
    SubpassAttachmentBindings, SubpassDependencyDesc, SubpassDependencyEndpoint,
    SubpassDependencyRegion, SubresourceRange, SwapchainHandle, TextureAspect, TextureBarrier,
    TextureExtent, TextureOrigin, TextureResolve, TextureSubresourceRegion, TextureViewDesc,
    TextureViewHandle, TextureViewType, TransferEncoder,
};
use thiserror::Error;

use super::cache::RenderFrameCache;
use super::command_slots::{CommandSlotLease, CommandSlotPool};
use super::{GpuResource, RenderError, RenderResources, texture_state_for_format};

/// RHI queues used to execute a RenderGraph plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderQueues {
    pub graphics: QueueHandle,
    pub compute: Option<QueueHandle>,
    pub transfer: Option<QueueHandle>,
}

impl RenderQueues {
    pub fn new(graphics: QueueHandle) -> Self {
        Self {
            graphics,
            compute: None,
            transfer: None,
        }
    }

    pub fn with_compute(mut self, queue: QueueHandle) -> Self {
        self.compute = Some(queue);
        self
    }

    pub fn with_transfer(mut self, queue: QueueHandle) -> Self {
        self.transfer = Some(queue);
        self
    }

    pub fn get(&self, kind: QueueKind) -> Option<QueueHandle> {
        match kind {
            QueueKind::Graphics => Some(self.graphics),
            QueueKind::Compute => self.compute,
            QueueKind::Transfer => self.transfer,
        }
    }
}

/// Errors from command recording or frame submission.
#[derive(Debug, Error)]
pub enum RenderExecutionError {
    #[error("render resource error: {0}")]
    Resource(#[from] RenderError),
    #[error("plan requires a {0:?} queue, but RenderQueues does not provide one")]
    MissingQueue(QueueKind),
    #[error("standalone graphics pass {0:?} has no render pass group")]
    StandaloneGraphicsPass(PassId),
    #[error("resource {0:?} has no GPU handle for execution")]
    MissingGpuResource(ResourceId),
    #[error("resource {0:?} is not a texture and cannot be a render pass attachment")]
    ExpectedTexture(ResourceId),
    #[error("render pass group {0} has no lowered attachment metadata")]
    MissingGroupLowering(u32),
    #[error("render pass group {0} has no lowered group description")]
    MissingRenderPassGroup(u32),
    #[error("pass {0:?} is not present in the graph")]
    MissingPass(PassId),
    #[error("render frame cache does not match the supplied plan or has been destroyed")]
    StaleFrameCache,
    #[error("frame data must be prepared and frozen before executing a frame")]
    FrameDataNotPrepared,
    #[error("attachment resource {resource:?} has unsupported kind {kind:?}")]
    UnsupportedAttachmentKind {
        resource: ResourceId,
        kind: ResourceKind,
    },
    #[error("render pass group {0} produced an invalid framebuffer contract: {1}")]
    InvalidFramebufferContract(u32, String),
    #[error("pass {pass:?} recording failed: {source}")]
    PassRecording {
        pass: PassId,
        #[source]
        source: RhiError,
    },
    #[error("RHI error: {0}")]
    Rhi(#[from] RhiError),
    #[error("no free command slot; frames are retiring later than the in-flight budget allows")]
    CommandSlotExhausted,
}

/// Context for recording commands for one subpass inside a render pass group.
#[derive(Debug)]
pub struct RenderPassRecordContext<'a> {
    pub device: &'a Device,
    pub pass: PassId,
    pub group_index: u32,
    pub subpass: u32,
    pub framebuffer: FramebufferHandle,
    pub render_pass: RenderPassHandle,
    pub render_area: Rect2D,
    pub encoder: &'a RenderPassEncoder<'a>,
    pub resources: &'a RenderResources,
}

/// Context for recording commands for a standalone compute pass.
#[derive(Debug)]
pub struct ComputeRecordContext<'a> {
    pub device: &'a Device,
    pub pass: PassId,
    pub encoder: &'a ComputeEncoder<'a>,
    pub resources: &'a RenderResources,
}

/// Context for recording commands for a standalone transfer pass.
#[derive(Debug)]
pub struct TransferRecordContext<'a> {
    pub pass: PassId,
    pub encoder: &'a TransferEncoder<'a>,
    pub resources: &'a RenderResources,
}

/// User hook for recording pass work. Default methods are no-ops, allowing an
/// executor to run structural barriers and render pass setup with stub passes.
pub trait PassRecorder {
    /// Release graphics pipelines created against cached render passes before
    /// the frame loop destroys and rebuilds those render passes (swapchain
    /// recreation, resize, or contract changes). Called only after all
    /// submitted frames using the pipelines have completed.
    fn release_graphics_pipelines(&mut self, _device: &Device) -> Result<(), RhiError> {
        Ok(())
    }

    fn record_render_pass(
        &mut self,
        _context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn record_compute(&mut self, _context: &ComputeRecordContext<'_>) -> Result<(), RhiError> {
        Ok(())
    }

    fn record_transfer(&mut self, _context: &TransferRecordContext<'_>) -> Result<(), RhiError> {
        Ok(())
    }
}

/// GPU timestamp query pair recorded around one frame's command work.
///
/// When `pass_base_query` is set, each recorded work item additionally brackets
/// its own work with the consecutive pair `pass_base_query + 2 * item_index`.
/// The frame pair and the pass pairs must share one query pool whose slot has
/// room for `2 * (1 + pass_capacity)` queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTiming {
    pub query_pool: QueryPoolHandle,
    pub start_query: u32,
    pub end_query: u32,
    pub pass_base_query: Option<u32>,
}

impl RenderTiming {
    /// Frame-level timing without per-pass query pairs.
    pub fn frame(query_pool: QueryPoolHandle, start_query: u32, end_query: u32) -> Self {
        Self {
            query_pool,
            start_query,
            end_query,
            pass_base_query: None,
        }
    }
}

/// RenderGraph pass class reported alongside a per-pass GPU duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassTimingKind {
    Graphics,
    Compute,
    Transfer,
}

/// GPU duration measured for one recorded RenderGraph work item.
///
/// A render-pass group reports one duration covering every pass it merged and
/// keeps the merged pass names in `passes` in recording order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassGpuTiming {
    pub name: String,
    pub kind: PassTimingKind,
    pub passes: Vec<String>,
    pub duration: Duration,
}

/// Timestamp query pair reserved for one recorded work item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingBracket {
    pub name: String,
    pub kind: PassTimingKind,
    pub passes: Vec<String>,
    pub first_query: u32,
}

/// One submitted command list for a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueSubmissionRecord {
    pub queue: QueueKind,
    pub command_list: CommandListHandle,
    pub submission: SubmissionIndex,
}

/// Recorded and submitted command lists and synchronization objects for one frame.
///
/// Single-queue frames lease a persistent [`CommandSlotLease`]; destroying such a
/// frame returns the slot to its pool instead of destroying driver objects.
#[derive(Debug)]
pub struct ExecutedCommands {
    slot: Option<CommandSlotLease>,
    command_pools: Vec<CommandPoolHandle>,
    command_lists: Vec<CommandListHandle>,
    timeline_fences: Vec<FenceHandle>,
    submissions: Vec<QueueSubmissionRecord>,
    completion: Option<(FenceHandle, u64)>,
    timing_brackets: Vec<TimingBracket>,
    destroyed: bool,
}

impl ExecutedCommands {
    pub fn command_lists(&self) -> &[CommandListHandle] {
        &self.command_lists
    }

    pub fn submissions(&self) -> &[QueueSubmissionRecord] {
        &self.submissions
    }

    pub fn timeline_fences(&self) -> &[FenceHandle] {
        &self.timeline_fences
    }

    /// Per-work-item timestamp query pairs recorded for this frame, in recording
    /// order. Empty when the frame was submitted without per-pass timing.
    pub fn timing_brackets(&self) -> &[TimingBracket] {
        &self.timing_brackets
    }

    /// Fence and value that complete all frame work for single-queue plans.
    pub fn completion_fence(&self) -> Option<(FenceHandle, u64)> {
        self.completion
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        self.destroy_in_place(device)
    }

    fn destroy_in_place(&mut self, device: &Device) -> Result<(), RhiError> {
        if self.destroyed {
            return Ok(());
        }
        if let Some(mut slot) = self.slot.take() {
            let reset = slot.recycle(device);
            slot.release();
            reset?;
        } else {
            cleanup_command_objects(
                device,
                &self.command_pools,
                &self.command_lists,
                &self.timeline_fences,
            );
        }
        self.command_pools.clear();
        self.command_lists.clear();
        self.timeline_fences.clear();
        self.completion = None;
        self.destroyed = true;
        Ok(())
    }
}

/// Result of executing one frame, owning all temporary RHI objects created.
#[derive(Debug)]
pub struct ExecutedFrame {
    resources: RenderResources,
    render_passes: Vec<RenderPassHandle>,
    framebuffers: Vec<FramebufferHandle>,
    texture_views: Vec<TextureViewHandle>,
    commands: ExecutedCommands,
}

impl ExecutedFrame {
    pub fn resources(&self) -> &RenderResources {
        &self.resources
    }

    pub fn resources_mut(&mut self) -> &mut RenderResources {
        &mut self.resources
    }

    pub fn command_lists(&self) -> &[CommandListHandle] {
        self.commands.command_lists()
    }

    pub fn submissions(&self) -> &[QueueSubmissionRecord] {
        self.commands.submissions()
    }

    pub fn framebuffers(&self) -> &[FramebufferHandle] {
        &self.framebuffers
    }

    pub fn render_passes(&self) -> &[RenderPassHandle] {
        &self.render_passes
    }

    pub fn texture_views(&self) -> &[TextureViewHandle] {
        &self.texture_views
    }

    pub fn timeline_fences(&self) -> &[FenceHandle] {
        self.commands.timeline_fences()
    }

    pub fn completion_fence(&self) -> Option<(FenceHandle, u64)> {
        self.commands.completion_fence()
    }

    pub fn is_destroyed(&self) -> bool {
        self.commands.is_destroyed()
    }

    /// Destroy all temporary objects and owned GPU resources in dependency order.
    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        self.destroy_in_place(device)?;
        Ok(())
    }

    fn destroy_in_place(&mut self, device: &Device) -> Result<(), RhiError> {
        if self.is_destroyed() {
            return Ok(());
        }
        self.commands.destroy_in_place(device)?;
        cleanup_scene_objects(
            device,
            &mut self.resources,
            &self.framebuffers,
            &self.render_passes,
            &self.texture_views,
        )?;
        self.framebuffers.clear();
        self.render_passes.clear();
        self.texture_views.clear();
        Ok(())
    }
}

fn cleanup_command_objects(
    device: &Device,
    command_pools: &[CommandPoolHandle],
    command_lists: &[CommandListHandle],
    timeline_fences: &[FenceHandle],
) {
    for &list in command_lists.iter().rev() {
        if matches!(
            device.command_list_state(list),
            Ok(resonate_rhi::CommandListState::Recording)
        ) {
            let _ = device.end_command_list(list);
        }
        let _ = device.destroy_command_list(list);
    }
    for &pool in command_pools.iter().rev() {
        let _ = device.destroy_command_pool(pool);
    }
    for &fence in timeline_fences.iter().rev() {
        let _ = device.destroy_fence(fence);
    }
}

fn cleanup_scene_objects(
    device: &Device,
    resources: &mut RenderResources,
    framebuffers: &[FramebufferHandle],
    render_passes: &[RenderPassHandle],
    texture_views: &[TextureViewHandle],
) -> Result<(), RhiError> {
    for &framebuffer in framebuffers.iter().rev() {
        let _ = device.destroy_framebuffer(framebuffer);
    }
    for &render_pass in render_passes.iter().rev() {
        let _ = device.destroy_render_pass(render_pass);
    }
    for &view in texture_views.iter().rev() {
        let _ = device.destroy_texture_view(view);
    }
    resources.destroy(device)
}

#[derive(Debug)]
pub(super) struct PreparedGroup {
    pub(super) begin_info: RenderPassBeginInfo,
}

/// Records and submits a compiled RenderGraph plan using the RHI contract.
#[derive(Debug)]
pub struct RenderExecutor;

impl RenderExecutor {
    /// Execute `plan` on the provided queues, recording render pass groups and
    /// standalone passes and lowering cross-queue dependencies to timeline
    /// fence waits/signals. All GPU resources and temporary objects are owned
    /// by the returned frame.
    pub fn execute(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
    ) -> Result<ExecutedFrame, RenderExecutionError> {
        Self::execute_inner(
            device, queues, graph, plan, resolution, external, recorder, None, None,
        )
    }

    /// Execute one frame without cached objects and record a GPU timestamp
    /// query pair around the frame's command work.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_timing(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
        timing: RenderTiming,
    ) -> Result<ExecutedFrame, RenderExecutionError> {
        Self::execute_inner(
            device,
            queues,
            graph,
            plan,
            resolution,
            external,
            recorder,
            Some(timing),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_inner(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
        present_swapchain: Option<SwapchainHandle>,
    ) -> Result<ExecutedFrame, RenderExecutionError> {
        validate_queues(queues, plan)?;
        let mut resources = RenderResources::create(graph, plan, resolution, device, external)?;
        let prepared = match prepare_render_pass_groups(device, graph, plan, &resources, None) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = resources.destroy(device);
                return Err(error);
            }
        };
        let commands = match record_frame(
            device,
            queues,
            graph,
            plan,
            &resources,
            &prepared.groups,
            recorder,
            timing,
            present_swapchain,
            None,
        ) {
            Ok(commands) => commands,
            Err(error) => {
                let _ = cleanup_scene_objects(
                    device,
                    &mut resources,
                    &prepared.framebuffers,
                    &prepared.render_passes,
                    &prepared.texture_views,
                );
                return Err(error);
            }
        };
        Ok(ExecutedFrame {
            resources,
            render_passes: prepared.render_passes,
            framebuffers: prepared.framebuffers,
            texture_views: prepared.texture_views,
            commands,
        })
    }

    /// Record and submit one frame using resources, views, render passes, and
    /// framebuffers already cached by [`RenderFrameCache`]. The cache must
    /// have been updated for `plan` and must still be alive.
    pub fn execute_cached(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        cache: &RenderFrameCache,
        recorder: &mut dyn PassRecorder,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        Self::execute_cached_inner(
            device, queues, graph, plan, cache, recorder, None, None, None,
        )
    }

    /// Record and submit one cached frame while bracketing the command work
    /// with a GPU timestamp query pair.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_cached_with_timing(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        cache: &RenderFrameCache,
        recorder: &mut dyn PassRecorder,
        timing: RenderTiming,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        Self::execute_cached_inner(
            device,
            queues,
            graph,
            plan,
            cache,
            recorder,
            Some(timing),
            None,
            None,
        )
    }

    /// Record and submit one cached frame with optional GPU timing and
    /// swapchain presentation synchronization.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_cached_with_timing_and_presentation(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        cache: &RenderFrameCache,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
        present_swapchain: Option<SwapchainHandle>,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        Self::execute_cached_inner(
            device,
            queues,
            graph,
            plan,
            cache,
            recorder,
            timing,
            present_swapchain,
            None,
        )
    }

    /// Record and submit one cached frame, leasing persistent command objects for
    /// single-queue plans. Multi-queue plans keep the per-frame command objects.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_cached_with_slots(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        cache: &RenderFrameCache,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
        present_swapchain: Option<SwapchainHandle>,
        slots: &Arc<CommandSlotPool>,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        Self::execute_cached_inner(
            device,
            queues,
            graph,
            plan,
            cache,
            recorder,
            timing,
            present_swapchain,
            Some(slots),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_cached_inner(
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        cache: &RenderFrameCache,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
        present_swapchain: Option<SwapchainHandle>,
        slots: Option<&Arc<CommandSlotPool>>,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        if cache.is_destroyed() || cache.plan() != plan {
            return Err(RenderExecutionError::StaleFrameCache);
        }
        validate_queues(queues, plan)?;
        record_frame(
            device,
            queues,
            graph,
            plan,
            cache.resources(),
            cache.prepared_groups(),
            recorder,
            timing,
            present_swapchain,
            slots,
        )
    }
}

fn validate_queues(queues: RenderQueues, plan: &ExecutionPlan) -> Result<(), RenderExecutionError> {
    for submission in plan.queue_submissions() {
        if queues.get(submission.queue).is_none() {
            return Err(RenderExecutionError::MissingQueue(submission.queue));
        }
        for wait in &submission.waits {
            if queues.get(wait.from_queue).is_none() {
                return Err(RenderExecutionError::MissingQueue(wait.from_queue));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn record_frame(
    device: &Device,
    queues: RenderQueues,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resources: &RenderResources,
    prepared: &BTreeMap<u32, PreparedGroup>,
    recorder: &mut dyn PassRecorder,
    timing: Option<RenderTiming>,
    present_swapchain: Option<SwapchainHandle>,
    slots: Option<&Arc<CommandSlotPool>>,
) -> Result<ExecutedCommands, RenderExecutionError> {
    let timeline_semaphores = device.caps().features.timeline_semaphores;
    if !timeline_semaphores && plan.queue_submissions().len() > 1 {
        return Err(RenderExecutionError::Rhi(RhiError::UnsupportedFeature {
            feature: "timeline semaphores required for multi-queue RenderGraph execution",
        }));
    }
    if let Some(slots) = slots
        && plan.queue_submissions().len() == 1
    {
        return record_frame_in_slot(
            device,
            queues,
            graph,
            plan,
            resources,
            prepared,
            recorder,
            timing,
            present_swapchain,
            slots,
        );
    }
    let mut command_pools: Vec<CommandPoolHandle> = Vec::new();
    let mut command_lists: Vec<CommandListHandle> = Vec::new();
    let mut timeline_fences: Vec<FenceHandle> = Vec::new();
    let mut queue_objects: Vec<(QueueKind, CommandPoolHandle, FenceHandle)> = Vec::new();
    for submission in plan.queue_submissions() {
        if queue_objects
            .iter()
            .any(|(queue, _, _)| *queue == submission.queue)
        {
            continue;
        }
        let pool = match device.create_command_pool(CommandPoolDesc {
            queue: submission.queue,
            thread: 0,
            frame_slot: 0,
        }) {
            Ok(pool) => pool,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        command_pools.push(pool);
        let fence_result = if timeline_semaphores {
            device.create_timeline_fence(0)
        } else {
            device.create_fence()
        };
        let fence = match fence_result {
            Ok(fence) => fence,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        timeline_fences.push(fence);
        queue_objects.push((submission.queue, pool, fence));
    }

    let steps = match collect_work_steps(plan) {
        Ok(steps) => steps,
        Err(error) => {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error);
        }
    };

    let mut submissions = Vec::new();
    let mut timing_brackets = Vec::new();
    let mut seen_barriers = BTreeSet::new();
    let single_queue = plan.queue_submissions().len() == 1;
    let total_steps = steps.len();
    let mut first_step_for_queue: Vec<(QueueKind, usize)> = Vec::new();
    let mut last_step_for_queue: Vec<(QueueKind, usize)> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if let Some(entry) = last_step_for_queue
            .iter_mut()
            .find(|(queue, _)| *queue == step.submission.queue)
        {
            entry.1 = index;
        } else {
            first_step_for_queue.push((step.submission.queue, index));
            last_step_for_queue.push((step.submission.queue, index));
        }
    }
    let mut queue_last_signal: Vec<(QueueKind, u64)> = Vec::new();
    let mut completion = None;
    for (step_index, step) in steps.into_iter().enumerate() {
        let queue = step.submission.queue;
        let Some(&(_, pool, _)) = queue_objects
            .iter()
            .find(|(candidate, _, _)| *candidate == queue)
        else {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(RenderExecutionError::MissingQueue(queue));
        };
        let Some(queue_handle) = queues.get(queue) else {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(RenderExecutionError::MissingQueue(queue));
        };
        let list = match device.create_command_list(pool) {
            Ok(list) => list,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        command_lists.push(list);

        let mut waits = Vec::new();
        let mut wait_error = None;
        for wait in step
            .submission
            .waits
            .iter()
            .filter(|wait| item_contains_pass(step.item, wait.before_pass))
            .filter(|_| timeline_semaphores)
        {
            let Some(&(_, _, fence)) = queue_objects
                .iter()
                .find(|(candidate, _, _)| *candidate == wait.from_queue)
            else {
                wait_error = Some(RenderExecutionError::MissingQueue(wait.from_queue));
                break;
            };
            waits.push(FenceWait {
                fence,
                value: wait.value,
            });
        }
        if let Some(error) = wait_error {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error);
        }
        let graph_signal = step
            .submission
            .signals
            .iter()
            .filter(|signal| item_contains_pass(step.item, signal.after_pass))
            .map(|signal| signal.value)
            .max();
        let is_first_for_queue = first_step_for_queue
            .iter()
            .any(|(candidate, index)| *candidate == queue && *index == step_index);
        let is_last_for_queue = last_step_for_queue
            .iter()
            .any(|(candidate, index)| *candidate == queue && *index == step_index);
        let previous_signal = queue_last_signal
            .iter()
            .find(|(candidate, _)| *candidate == queue)
            .map(|(_, value)| *value)
            .unwrap_or(0);
        let signal_value = if timeline_semaphores {
            match (graph_signal, is_last_for_queue) {
                (Some(value), _) => Some(value.max(previous_signal.saturating_add(1))),
                (None, true) => Some(previous_signal.saturating_add(1)),
                (None, false) => None,
            }
        } else if is_last_for_queue {
            Some(1)
        } else {
            None
        };
        if let Some(value) = signal_value
            && timeline_semaphores
        {
            if let Some(entry) = queue_last_signal
                .iter_mut()
                .find(|(candidate, _)| *candidate == queue)
            {
                entry.1 = value;
            } else {
                queue_last_signal.push((queue, value));
            }
        }
        let signal = match signal_value {
            Some(value) => {
                let Some(&(_, _, fence)) = queue_objects
                    .iter()
                    .find(|(candidate, _, _)| *candidate == queue)
                else {
                    cleanup_command_objects(
                        device,
                        &command_pools,
                        &command_lists,
                        &timeline_fences,
                    );
                    return Err(RenderExecutionError::MissingQueue(queue));
                };
                if single_queue && is_last_for_queue {
                    completion = Some((fence, value));
                }
                Some(FenceSignal { fence, value })
            }
            None => None,
        };
        let presentation =
            if queue == QueueKind::Graphics && (is_first_for_queue || is_last_for_queue) {
                present_swapchain.map(|swapchain| PresentationSubmit {
                    swapchain,
                    wait_for_acquire: is_first_for_queue,
                    signal_present_ready: is_last_for_queue,
                })
            } else {
                None
            };
        let bracket = timing_bracket_for_item(graph, step.item, timing, step_index);
        if let Some(bracket) = &bracket {
            timing_brackets.push(bracket.clone());
        }
        if let Err(error) = record_item(
            device,
            list,
            queue,
            graph,
            plan,
            prepared,
            resources,
            recorder,
            step.item,
            &mut seen_barriers,
            timing,
            timing.is_some() && step_index == 0,
            timing.is_some() && single_queue && step_index + 1 == total_steps,
            bracket.as_ref().map(|bracket| bracket.first_query),
        ) {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error);
        }
        let submission = device.submit_with_info(SubmitInfo {
            queue: queue_handle,
            command_lists: vec![list],
            waits,
            signal,
            presentation,
        });
        match submission {
            Ok(index) => submissions.push(QueueSubmissionRecord {
                queue,
                command_list: list,
                submission: index,
            }),
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        }
    }
    if !single_queue && !last_step_for_queue.is_empty() {
        let completion_fence = match device.create_timeline_fence(0) {
            Ok(fence) => fence,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        timeline_fences.push(completion_fence);
        let final_queue = last_step_for_queue[0].0;
        let Some(&(_, pool, _)) = queue_objects
            .iter()
            .find(|(candidate, _, _)| *candidate == final_queue)
        else {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(RenderExecutionError::MissingQueue(final_queue));
        };
        let Some(queue_handle) = queues.get(final_queue) else {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(RenderExecutionError::MissingQueue(final_queue));
        };
        let list = match device.create_command_list(pool) {
            Ok(list) => list,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        command_lists.push(list);
        if let Err(error) = device.begin_command_list(list) {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error.into());
        }
        if let Some(timing) = timing
            && let Err(error) =
                write_timing_timestamp(device, list, timing, timing.end_query, final_queue)
        {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error.into());
        }
        if let Err(error) = device.end_command_list(list) {
            cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
            return Err(error.into());
        }
        let mut waits = Vec::new();
        for &(queue, value) in &queue_last_signal {
            if queue == final_queue {
                continue;
            }
            let Some(&(_, _, fence)) = queue_objects
                .iter()
                .find(|(candidate, _, _)| *candidate == queue)
            else {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(RenderExecutionError::MissingQueue(queue));
            };
            waits.push(FenceWait { fence, value });
        }
        let submission = match device.submit_with_info(SubmitInfo {
            queue: queue_handle,
            command_lists: vec![list],
            waits,
            signal: Some(FenceSignal {
                fence: completion_fence,
                value: 1,
            }),
            presentation: None,
        }) {
            Ok(submission) => submission,
            Err(error) => {
                cleanup_command_objects(device, &command_pools, &command_lists, &timeline_fences);
                return Err(error.into());
            }
        };
        submissions.push(QueueSubmissionRecord {
            queue: final_queue,
            command_list: list,
            submission,
        });
        completion = Some((completion_fence, 1));
    }
    let _ = total_steps;
    Ok(ExecutedCommands {
        slot: None,
        command_pools,
        command_lists,
        timeline_fences,
        submissions,
        completion,
        timing_brackets,
        destroyed: false,
    })
}

/// Flatten plan work items into pass order, breaking ties by queue rank.
///
/// PassId values are allocated densely by RenderGraph; a flat index table avoids
/// per-frame tree allocation and log-n lookup on the execution path.
fn collect_work_steps(plan: &ExecutionPlan) -> Result<Vec<WorkStep<'_>>, RenderExecutionError> {
    let pass_slots = plan
        .passes()
        .iter()
        .map(|pass| pass.0 as usize)
        .max()
        .map_or(0, |max| max + 1);
    let mut pass_order = vec![usize::MAX; pass_slots];
    for (index, pass) in plan.passes().iter().enumerate() {
        pass_order[pass.0 as usize] = index;
    }
    let mut steps: Vec<WorkStep<'_>> = Vec::new();
    for submission in plan.queue_submissions() {
        for item in &submission.items {
            let first_pass = item_first_pass(item);
            let order = pass_order
                .get(first_pass.0 as usize)
                .copied()
                .filter(|order| *order != usize::MAX);
            let Some(order) = order else {
                return Err(RenderExecutionError::MissingPass(first_pass));
            };
            steps.push(WorkStep {
                submission,
                item,
                order,
            });
        }
    }
    steps.sort_by_key(|step| (step.order, queue_rank(step.submission.queue)));
    Ok(steps)
}

/// Record a single-queue frame into one leased command slot and submit it once.
///
/// Recording all work items into one command list keeps barrier and subpass
/// semantics identical; only the submission granularity changes.
#[allow(clippy::too_many_arguments)]
fn record_frame_in_slot(
    device: &Device,
    queues: RenderQueues,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resources: &RenderResources,
    prepared: &BTreeMap<u32, PreparedGroup>,
    recorder: &mut dyn PassRecorder,
    timing: Option<RenderTiming>,
    present_swapchain: Option<SwapchainHandle>,
    slots: &Arc<CommandSlotPool>,
) -> Result<ExecutedCommands, RenderExecutionError> {
    let queue = plan.queue_submissions()[0].queue;
    let queue_handle = queues
        .get(queue)
        .ok_or(RenderExecutionError::MissingQueue(queue))?;
    let steps = collect_work_steps(plan)?;
    let lease = slots
        .acquire(device, queue)?
        .ok_or(RenderExecutionError::CommandSlotExhausted)?;
    let list = lease.command_list();
    device.begin_command_list(list)?;
    if let Some(timing) = timing {
        write_timing_timestamp(device, list, timing, timing.start_query, queue)?;
    }
    let mut seen_barriers = BTreeSet::new();
    let mut timing_brackets = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let bracket = timing_bracket_for_item(graph, step.item, timing, index);
        let Some(timing) = timing else {
            record_work_item(
                device,
                list,
                queue,
                graph,
                plan,
                prepared,
                resources,
                recorder,
                step.item,
                &mut seen_barriers,
            )?;
            continue;
        };
        let bracket = match bracket {
            Some(bracket) => {
                write_timing_timestamp(device, list, timing, bracket.first_query, queue)?;
                Some(bracket)
            }
            None => None,
        };
        record_work_item(
            device,
            list,
            queue,
            graph,
            plan,
            prepared,
            resources,
            recorder,
            step.item,
            &mut seen_barriers,
        )?;
        if let Some(bracket) = bracket {
            write_timing_timestamp(device, list, timing, bracket.first_query + 1, queue)?;
            timing_brackets.push(bracket);
        }
    }
    if let Some(timing) = timing {
        write_timing_timestamp(device, list, timing, timing.end_query, queue)?;
    }
    device.end_command_list(list)?;
    let fence = lease.fence();
    let fence_value = lease.fence_value();
    let presentation = present_swapchain.map(|swapchain| PresentationSubmit {
        swapchain,
        wait_for_acquire: true,
        signal_present_ready: true,
    });
    let submission = device.submit_with_info(SubmitInfo {
        queue: queue_handle,
        command_lists: vec![list],
        waits: Vec::new(),
        signal: Some(FenceSignal {
            fence,
            value: fence_value,
        }),
        presentation,
    })?;
    Ok(ExecutedCommands {
        slot: Some(lease),
        command_pools: Vec::new(),
        command_lists: vec![list],
        timeline_fences: vec![fence],
        submissions: vec![QueueSubmissionRecord {
            queue,
            command_list: list,
            submission,
        }],
        completion: Some((fence, fence_value)),
        timing_brackets,
        destroyed: false,
    })
}

#[derive(Debug)]
pub(super) struct PreparedRenderPassGroups {
    pub(super) groups: BTreeMap<u32, PreparedGroup>,
    pub(super) render_passes: Vec<RenderPassHandle>,
    pub(super) framebuffers: Vec<FramebufferHandle>,
    pub(super) texture_views: Vec<TextureViewHandle>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_render_pass_groups(
    device: &Device,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resources: &RenderResources,
    reusable_render_passes: Option<&[RenderPassHandle]>,
) -> Result<PreparedRenderPassGroups, RenderExecutionError> {
    let mut render_passes = Vec::new();
    let mut created_render_passes = Vec::new();
    let mut framebuffers = Vec::new();
    let mut texture_views = Vec::new();
    let prepared = (|| -> Result<BTreeMap<u32, PreparedGroup>, RenderExecutionError> {
        let mut views_by_resource: BTreeMap<ResourceId, TextureViewHandle> = BTreeMap::new();
        let mut prepared = BTreeMap::new();
        for group in plan.render_pass_groups() {
            let lowering = plan
                .render_pass_group_lowering(group.index)
                .ok_or(RenderExecutionError::MissingGroupLowering(group.index))?;
            let attachment_resources: BTreeSet<ResourceId> = lowering
                .attachments
                .iter()
                .map(|attachment| attachment.resource)
                .collect();
            let mut color_attachments = Vec::new();
            let mut framebuffer_color = Vec::new();
            let mut color_resources = Vec::new();
            let mut resolve_attachments = Vec::new();
            let mut resolve_targets = BTreeSet::new();
            let mut depth_stencil = None;
            let mut depth_resource = None;
            let mut framebuffer_depth = None;
            let mut input_attachments = Vec::new();
            let mut input_resources = Vec::new();
            let mut framebuffer_input = Vec::new();
            let mut clear_colors = Vec::new();
            let mut width = 0u32;
            let mut height = 0u32;
            let mut layers = 1u32;
            let mut group_extent = None;
            for attachment in &lowering.attachments {
                let gpu = resources.get(attachment.resource).ok_or(
                    RenderExecutionError::MissingGpuResource(attachment.resource),
                )?;
                let texture = gpu
                    .as_texture()
                    .ok_or(RenderExecutionError::ExpectedTexture(attachment.resource))?;
                let texture_desc = device.texture_desc(texture)?;
                let texture_extent = (
                    texture_desc.width,
                    texture_desc.height,
                    texture_desc.depth_or_layers,
                );
                match group_extent {
                    None => {
                        group_extent = Some(texture_extent);
                        width = texture_desc.width;
                        height = texture_desc.height;
                        layers = texture_desc.depth_or_layers;
                    }
                    Some((expected_width, expected_height, expected_layers))
                        if texture_extent != (expected_width, expected_height, expected_layers) =>
                    {
                        return Err(RenderExecutionError::InvalidFramebufferContract(
                            group.index,
                            format!(
                                "attachment {resource:?} extent {}x{}x{} does not match render pass group extent {expected_width}x{expected_height}x{expected_layers}",
                                texture_desc.width,
                                texture_desc.height,
                                texture_desc.depth_or_layers,
                                resource = attachment.resource,
                            ),
                        ));
                    }
                    Some(_) => {}
                }
                let view = if let Some(&view) = views_by_resource.get(&attachment.resource) {
                    view
                } else {
                    let view = create_attachment_view(
                        device,
                        graph,
                        attachment.resource,
                        texture,
                        &texture_desc,
                    )?;
                    texture_views.push(view);
                    views_by_resource.insert(attachment.resource, view);
                    view
                };
                match attachment.role {
                    AttachmentRole::Color => {
                        let color_attachment =
                            u32::try_from(color_attachments.len()).map_err(|_| {
                                RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    "render pass group declares too many color attachments"
                                        .to_string(),
                                )
                            })?;
                        let mut resolve_view = None;
                        if let Some(target_resource) = attachment.resolve_target {
                            if attachment_resources.contains(&target_resource)
                                || !resolve_targets.insert(target_resource)
                            {
                                return Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "resolve target {target_resource:?} conflicts with another attachment or resolve in the render pass group"
                                    ),
                                ));
                            }
                            let target_gpu = resources
                                .get(target_resource)
                                .ok_or(RenderExecutionError::MissingGpuResource(target_resource))?;
                            let target_texture = target_gpu
                                .as_texture()
                                .ok_or(RenderExecutionError::ExpectedTexture(target_resource))?;
                            let target_desc = device.texture_desc(target_texture)?;
                            if target_desc.sample_count != 1
                                || target_desc.format != texture_desc.format
                                || target_desc.width != texture_desc.width
                                || target_desc.height != texture_desc.height
                                || target_desc.depth_or_layers != texture_desc.depth_or_layers
                            {
                                return Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "resolve target {target_resource:?} must be a single-sampled texture matching source {attachment_resource:?} format and extent (target {target_desc:?}, source {texture_desc:?})",
                                        attachment_resource = attachment.resource,
                                        target_resource = target_resource,
                                    ),
                                ));
                            }
                            let view = if let Some(&view) = views_by_resource.get(&target_resource)
                            {
                                view
                            } else {
                                let view = create_attachment_view(
                                    device,
                                    graph,
                                    target_resource,
                                    target_texture,
                                    &target_desc,
                                )?;
                                texture_views.push(view);
                                views_by_resource.insert(target_resource, view);
                                view
                            };
                            resolve_view = Some(view);
                            resolve_attachments.push(ResolveAttachmentDesc {
                                color_attachment,
                                format: target_desc.format,
                            });
                        }
                        color_attachments.push(resonate_rhi::ColorAttachmentDesc {
                            format: texture_desc.format,
                            sample_count: texture_desc.sample_count,
                            load_op: attachment.load_op,
                            store_op: attachment.store_op,
                        });
                        color_resources.push(attachment.resource);
                        framebuffer_color.push(FramebufferAttachment { view, resolve_view });
                        clear_colors.push(clear_color_for(texture_desc.format, attachment.load_op));
                    }
                    AttachmentRole::DepthStencil => {
                        let mut resolve_view = None;
                        let mut resolve_format = None;
                        let mut depth_resolve_mode =
                            resonate_rhi::DepthStencilResolveMode::SampleZero;
                        let mut stencil_resolve_mode =
                            resonate_rhi::DepthStencilResolveMode::SampleZero;
                        if let Some(target_resource) = attachment.resolve_target {
                            if attachment_resources.contains(&target_resource)
                                || !resolve_targets.insert(target_resource)
                            {
                                return Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "depth resolve target {target_resource:?} conflicts with another attachment or resolve in the render pass group"
                                    ),
                                ));
                            }
                            let target_gpu = resources
                                .get(target_resource)
                                .ok_or(RenderExecutionError::MissingGpuResource(target_resource))?;
                            let target_texture = target_gpu
                                .as_texture()
                                .ok_or(RenderExecutionError::ExpectedTexture(target_resource))?;
                            let target_desc = device.texture_desc(target_texture)?;
                            if target_desc.sample_count != 1
                                || target_desc.format != texture_desc.format
                                || target_desc.width != texture_desc.width
                                || target_desc.height != texture_desc.height
                                || target_desc.depth_or_layers != texture_desc.depth_or_layers
                            {
                                return Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "depth resolve target {target_resource:?} must be a single-sampled texture matching source {attachment_resource:?} format and extent (target {target_desc:?}, source {texture_desc:?})",
                                        attachment_resource = attachment.resource,
                                        target_resource = target_resource,
                                    ),
                                ));
                            }
                            let view = if let Some(&view) = views_by_resource.get(&target_resource)
                            {
                                view
                            } else {
                                let view = create_attachment_view(
                                    device,
                                    graph,
                                    target_resource,
                                    target_texture,
                                    &target_desc,
                                )?;
                                texture_views.push(view);
                                views_by_resource.insert(target_resource, view);
                                view
                            };
                            resolve_view = Some(view);
                            resolve_format = Some(target_desc.format);
                            depth_resolve_mode = attachment.depth_resolve_mode;
                            stencil_resolve_mode = attachment.stencil_resolve_mode;
                        }
                        depth_stencil = Some(DepthStencilAttachmentDesc {
                            format: texture_desc.format,
                            sample_count: texture_desc.sample_count,
                            load_op: attachment.load_op,
                            store_op: attachment.store_op,
                            stencil_load_op: texture_desc
                                .format
                                .has_stencil()
                                .then_some(attachment.load_op),
                            stencil_store_op: texture_desc
                                .format
                                .has_stencil()
                                .then_some(attachment.store_op),
                            resolve_format,
                            depth_resolve_mode,
                            stencil_resolve_mode,
                        });
                        depth_resource = Some(attachment.resource);
                        framebuffer_depth = Some(FramebufferAttachment { view, resolve_view });
                    }
                    AttachmentRole::Input => {
                        input_attachments.push(InputAttachmentDesc {
                            format: texture_desc.format,
                            sample_count: texture_desc.sample_count,
                        });
                        input_resources.push(attachment.resource);
                        framebuffer_input.push(FramebufferAttachment {
                            view,
                            resolve_view: None,
                        });
                    }
                }
            }
            if width == 0 || height == 0 {
                return Err(RenderExecutionError::InvalidFramebufferContract(
                    group.index,
                    "render pass group has no color or depth attachments".to_string(),
                ));
            }
            let color_count = color_attachments.len();
            let depth_count = usize::from(depth_stencil.is_some());
            let subpass_attachments = lowering
                .subpasses
                .iter()
                .map(|subpass| {
                    let color_refs = subpass
                        .color_attachments
                        .iter()
                        .map(|&resource| {
                            color_resources
                                .iter()
                                .position(|candidate| *candidate == resource)
                                .map(|index| index as u32)
                                .ok_or_else(|| {
                                    RenderExecutionError::InvalidFramebufferContract(
                                        group.index,
                                        format!(
                                            "subpass {} references non-color attachment {resource:?} as a color attachment",
                                            subpass.index
                                        ),
                                    )
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let input_refs = subpass
                        .input_attachments
                        .iter()
                        .map(|&resource| {
                            if let Some(index) =
                                color_resources.iter().position(|candidate| *candidate == resource)
                            {
                                Ok(index as u32)
                            } else if depth_resource == Some(resource) {
                                Ok(color_count as u32)
                            } else if let Some(index) =
                                input_resources.iter().position(|candidate| *candidate == resource)
                            {
                                Ok((color_count + depth_count + index) as u32)
                            } else {
                                Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "subpass {} references {resource:?} as an input attachment but it has no render pass attachment slot",
                                        subpass.index
                                    ),
                                ))
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    if subpass.depth_stencil.is_some() && depth_resource.is_none() {
                        return Err(RenderExecutionError::InvalidFramebufferContract(
                            group.index,
                            format!(
                                "subpass {} uses a depth/stencil attachment not present in the render pass group",
                                subpass.index
                            ),
                        ));
                    }
                    let preserve_refs = subpass
                        .preserve_attachments
                        .iter()
                        .map(|&resource| {
                            if let Some(index) =
                                color_resources.iter().position(|candidate| *candidate == resource)
                            {
                                Ok(index as u32)
                            } else if depth_resource == Some(resource) {
                                Ok(color_count as u32)
                            } else if let Some(index) =
                                input_resources.iter().position(|candidate| *candidate == resource)
                            {
                                Ok((color_count + depth_count + index) as u32)
                            } else {
                                Err(RenderExecutionError::InvalidFramebufferContract(
                                    group.index,
                                    format!(
                                        "subpass {} preserves {resource:?} but it has no render pass attachment slot",
                                        subpass.index
                                    ),
                                ))
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(SubpassAttachmentBindings {
                        color_attachments: color_refs,
                        depth_stencil: subpass.depth_stencil.is_some(),
                        input_attachments: input_refs,
                        resolve_attachments: !subpass.resolve_attachments.is_empty(),
                        preserve_attachments: preserve_refs,
                    })
                })
                .collect::<Result<Vec<_>, RenderExecutionError>>()?;
            let subpass_dependencies = lowering
                .subpasses
                .iter()
                .flat_map(|subpass| subpass.dependencies_before.iter())
                .map(|dependency| {
                    subpass_dependency_desc(
                        dependency,
                        &lowering.attachments,
                        &input_attachments,
                        color_count,
                        depth_count,
                    )
                })
                .collect::<Vec<_>>();
            let render_pass_desc = RenderPassDesc {
                color_attachments,
                depth_stencil,
                input_attachments,
                resolve_attachments,
                subpass_count: lowering.subpasses.len().max(1) as u32,
                subpass_dependencies,
                subpass_attachments,
            };
            let reusable = reusable_render_passes
                .and_then(|passes| passes.get(group.index as usize))
                .copied()
                .filter(|handle| {
                    device.render_pass_desc(*handle).ok().as_ref() == Some(&render_pass_desc)
                });
            let render_pass = match reusable {
                Some(handle) => handle,
                None => {
                    let handle = device.create_render_pass(render_pass_desc)?;
                    created_render_passes.push(handle);
                    handle
                }
            };
            render_passes.push(render_pass);
            let framebuffer = device.create_framebuffer(FramebufferDesc {
                render_pass,
                width,
                height,
                layers,
                color_attachments: framebuffer_color,
                depth_stencil: framebuffer_depth,
                input_attachments: framebuffer_input,
            })?;
            framebuffers.push(framebuffer);
            let depth_clear = lowering
                .attachments
                .iter()
                .any(|attachment| {
                    attachment.role == AttachmentRole::DepthStencil
                        && attachment.load_op == resonate_rhi::AttachmentLoadOp::Clear
                })
                .then_some(ClearDepthStencilValue {
                    depth: 0.0,
                    stencil: 0,
                });
            prepared.insert(
                group.index,
                PreparedGroup {
                    begin_info: RenderPassBeginInfo {
                        framebuffer,
                        render_area: Rect2D {
                            x: 0,
                            y: 0,
                            width,
                            height,
                        },
                        clear_colors,
                        clear_depth_stencil: depth_clear,
                    },
                },
            );
        }
        Ok(prepared)
    })();
    match prepared {
        Ok(groups) => Ok(PreparedRenderPassGroups {
            groups,
            render_passes,
            framebuffers,
            texture_views,
        }),
        Err(error) => {
            for &framebuffer in framebuffers.iter().rev() {
                let _ = device.destroy_framebuffer(framebuffer);
            }
            for &render_pass in created_render_passes.iter().rev() {
                let _ = device.destroy_render_pass(render_pass);
            }
            for &view in texture_views.iter().rev() {
                let _ = device.destroy_texture_view(view);
            }
            Err(error)
        }
    }
}

fn subpass_dependency_desc(
    dependency: &RenderPassSubpassDependency,
    attachments: &[crate::graph::RenderPassAttachmentLowering],
    input_attachments: &[InputAttachmentDesc],
    color_count: usize,
    depth_count: usize,
) -> SubpassDependencyDesc {
    let physical_role = attachments
        .iter()
        .find(|attachment| attachment.resource == dependency.resource)
        .map(|attachment| attachment.role)
        .unwrap_or(AttachmentRole::Color);
    let (src_stage, src_read_access, src_write_access) =
        attachment_stage_access(dependency.src_role);
    let (dst_stage, dst_read_access, dst_write_access) =
        attachment_stage_access(dependency.dst_role);
    let (src_access, dst_access) = match dependency.kind {
        DependencyReason::ReadAfterWrite { .. } => (src_write_access, dst_read_access),
        DependencyReason::WriteAfterRead { .. } => (src_read_access, dst_write_access),
        DependencyReason::WriteAfterWrite { .. } => (src_write_access, dst_write_access),
        DependencyReason::FrameData { .. } | DependencyReason::Explicit => {
            (AccessFlags::NONE, AccessFlags::NONE)
        }
    };
    let region = dependency.region_scoped.then(|| {
        let position = match physical_role {
            AttachmentRole::Color => attachments
                .iter()
                .filter(|attachment| attachment.role == AttachmentRole::Color)
                .position(|attachment| attachment.resource == dependency.resource)
                .unwrap_or(0),
            AttachmentRole::DepthStencil => 0,
            AttachmentRole::Input => attachments
                .iter()
                .filter(|attachment| attachment.role == AttachmentRole::Input)
                .position(|attachment| attachment.resource == dependency.resource)
                .unwrap_or(0),
        };
        let (attachment, aspect) = match physical_role {
            AttachmentRole::Color => (position, TextureAspect::Color),
            AttachmentRole::DepthStencil => (color_count, TextureAspect::Depth),
            AttachmentRole::Input => {
                let aspect = input_attachments
                    .get(position)
                    .filter(|attachment| attachment.format.is_depth_stencil())
                    .map_or(TextureAspect::Color, |_| TextureAspect::Depth);
                (color_count + depth_count + position, aspect)
            }
        };
        SubpassDependencyRegion {
            attachment: attachment as u32,
            aspect,
        }
    });
    SubpassDependencyDesc {
        src_subpass: SubpassDependencyEndpoint::Subpass(dependency.from_subpass),
        dst_subpass: SubpassDependencyEndpoint::Subpass(dependency.to_subpass),
        src_stage,
        dst_stage,
        src_access,
        dst_access,
        region,
    }
}

fn attachment_stage_access(role: AttachmentRole) -> (PipelineStage, AccessFlags, AccessFlags) {
    match role {
        AttachmentRole::Color => (
            PipelineStage::RENDER_TARGET,
            AccessFlags::COLOR_ATTACHMENT_READ,
            AccessFlags::COLOR_ATTACHMENT_WRITE,
        ),
        AttachmentRole::DepthStencil => (
            PipelineStage::DEPTH_STENCIL,
            AccessFlags::DEPTH_STENCIL_READ,
            AccessFlags::DEPTH_STENCIL_WRITE,
        ),
        AttachmentRole::Input => (
            PipelineStage::FRAGMENT_SHADER,
            AccessFlags::INPUT_ATTACHMENT_READ,
            AccessFlags::INPUT_ATTACHMENT_READ,
        ),
    }
}

fn clear_color_for(
    format: resonate_rhi::TextureFormat,
    load_op: resonate_rhi::AttachmentLoadOp,
) -> ClearColorValue {
    if format.is_uint() {
        ClearColorValue::Uint(if load_op == resonate_rhi::AttachmentLoadOp::Clear {
            [0, 0, 0, 1]
        } else {
            [0, 0, 0, 0]
        })
    } else if load_op == resonate_rhi::AttachmentLoadOp::Clear {
        ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])
    } else {
        ClearColorValue::Float([0.0; 4])
    }
}

fn create_attachment_view(
    device: &Device,
    graph: &RenderGraph,
    resource: ResourceId,
    texture: resonate_rhi::TextureHandle,
    texture_desc: &resonate_rhi::TextureDesc,
) -> Result<TextureViewHandle, RenderExecutionError> {
    let kind = graph
        .resource(resource)
        .map(|desc| desc.kind)
        .ok_or(RenderExecutionError::MissingGpuResource(resource))?;
    let (view_type, layers) = match kind {
        ResourceKind::Texture2D => (TextureViewType::D2, 1),
        ResourceKind::Texture2DArray => (TextureViewType::D2Array, texture_desc.depth_or_layers),
        other => {
            return Err(RenderExecutionError::UnsupportedAttachmentKind {
                resource,
                kind: other,
            });
        }
    };
    let aspect = if texture_desc.format.is_depth_stencil() {
        TextureAspect::Depth
    } else {
        TextureAspect::Color
    };
    Ok(device.create_texture_view(TextureViewDesc {
        texture,
        view_type,
        format: None,
        aspect,
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: layers,
    })?)
}

fn write_timing_timestamp(
    device: &Device,
    list: CommandListHandle,
    timing: RenderTiming,
    query: u32,
    queue: QueueKind,
) -> Result<(), RhiError> {
    if queue == QueueKind::Transfer {
        let encoder = device.begin_transfer_encoder(list)?;
        let result = encoder.write_timestamp(timing.query_pool, query, PipelineStage::ALL_COMMANDS);
        let end = encoder.end();
        result?;
        end
    } else {
        let encoder = device.begin_compute_encoder(list)?;
        let result = encoder.write_timestamp(timing.query_pool, query, PipelineStage::ALL_COMMANDS);
        let end = encoder.end();
        result?;
        end
    }
}

struct WorkStep<'a> {
    submission: &'a QueueSubmissionPlan,
    item: &'a QueueWorkItem,
    order: usize,
}

fn queue_rank(queue: QueueKind) -> u8 {
    match queue {
        QueueKind::Graphics => 0,
        QueueKind::Compute => 1,
        QueueKind::Transfer => 2,
    }
}

fn item_first_pass(item: &QueueWorkItem) -> PassId {
    match item {
        QueueWorkItem::RenderPass { passes, .. } => passes.first().copied().unwrap_or(PassId(0)),
        QueueWorkItem::StandalonePass(pass) => *pass,
    }
}

fn item_contains_pass(item: &QueueWorkItem, pass: PassId) -> bool {
    match item {
        QueueWorkItem::RenderPass { passes, .. } => passes.contains(&pass),
        QueueWorkItem::StandalonePass(candidate) => *candidate == pass,
    }
}

/// Record one work item into `list`, bracketing it with the frame's start/end
/// timestamps when requested. Submission is the caller's responsibility.
///
/// `bracket_query` is the first query of the item's own timestamp pair; when
/// present it is written around the item work inside the same command list.
#[allow(clippy::too_many_arguments)]
fn record_item(
    device: &Device,
    list: CommandListHandle,
    queue: QueueKind,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    prepared: &BTreeMap<u32, PreparedGroup>,
    resources: &RenderResources,
    recorder: &mut dyn PassRecorder,
    item: &QueueWorkItem,
    seen_barriers: &mut BTreeSet<ResourceId>,
    timing: Option<RenderTiming>,
    write_start_timestamp: bool,
    write_end_timestamp: bool,
    bracket_query: Option<u32>,
) -> Result<(), RenderExecutionError> {
    device.begin_command_list(list)?;
    if write_start_timestamp && let Some(timing) = timing {
        write_timing_timestamp(device, list, timing, timing.start_query, queue)?;
    }
    if let (Some(timing), Some(query)) = (timing, bracket_query) {
        write_timing_timestamp(device, list, timing, query, queue)?;
    }
    record_work_item(
        device,
        list,
        queue,
        graph,
        plan,
        prepared,
        resources,
        recorder,
        item,
        seen_barriers,
    )?;
    if let (Some(timing), Some(query)) = (timing, bracket_query) {
        write_timing_timestamp(device, list, timing, query + 1, queue)?;
    }
    if write_end_timestamp && let Some(timing) = timing {
        write_timing_timestamp(device, list, timing, timing.end_query, queue)?;
    }
    device.end_command_list(list)?;
    Ok(())
}

/// Build the per-work-item timestamp bracket for `item`.
///
/// Returns `None` when the frame did not request per-pass timing, when the
/// query index overflows, or when the graph no longer holds the pass
/// descriptors; recording then simply omits that bracket.
fn timing_bracket_for_item(
    graph: &RenderGraph,
    item: &QueueWorkItem,
    timing: Option<RenderTiming>,
    index: usize,
) -> Option<TimingBracket> {
    let base = timing?.pass_base_query?;
    let first_query = base.checked_add(u32::try_from(index).ok()?.checked_mul(2)?)?;
    let (kind, names) = match item {
        QueueWorkItem::RenderPass { passes, .. } => {
            let names = passes
                .iter()
                .map(|pass| graph.pass(*pass).map(|desc| desc.name.clone()))
                .collect::<Option<Vec<_>>>()?;
            (PassTimingKind::Graphics, names)
        }
        QueueWorkItem::StandalonePass(pass) => {
            let desc = graph.pass(*pass)?;
            let kind = match desc.kind {
                PassKind::Graphics => PassTimingKind::Graphics,
                PassKind::Compute => PassTimingKind::Compute,
                PassKind::Transfer => PassTimingKind::Transfer,
            };
            (kind, vec![desc.name.clone()])
        }
    };
    let name = if names.len() == 1 {
        names[0].clone()
    } else {
        format!("group[{}]", names.join(", "))
    };
    Some(TimingBracket {
        name,
        kind,
        passes: names,
        first_query,
    })
}

#[allow(clippy::too_many_arguments)]
fn record_work_item(
    device: &Device,
    list: CommandListHandle,
    queue: QueueKind,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    prepared: &BTreeMap<u32, PreparedGroup>,
    resources: &RenderResources,
    recorder: &mut dyn PassRecorder,
    item: &QueueWorkItem,
    seen_barriers: &mut BTreeSet<ResourceId>,
) -> Result<(), RenderExecutionError> {
    match item {
        QueueWorkItem::RenderPass {
            group_index,
            passes,
        } => {
            let lowering = plan
                .render_pass_group_lowering(*group_index)
                .ok_or(RenderExecutionError::MissingGroupLowering(*group_index))?;
            // Attachment hazards between subpasses are expressed through
            // render-pass subpass dependencies. Only barriers for resources
            // not introduced by an earlier subpass of this group belong
            // before `begin_render_pass` (layout acquisition and first-use
            // transitions). Hoisting inter-subpass barriers here would order
            // them before the whole render pass and bypass the per-region
            // subpass dependencies.
            let mut barriers = Vec::new();
            let mut group_resources = BTreeSet::new();
            for &pass in passes {
                for barrier in plan.barriers_before(pass) {
                    let internal_attachment = group_resources.contains(&barrier.resource)
                        && lowering
                            .attachments
                            .iter()
                            .any(|attachment| attachment.resource == barrier.resource);
                    if internal_attachment {
                        continue;
                    }
                    record_plan_barrier(device, resources, barrier, seen_barriers, &mut barriers)?;
                }
                group_resources.extend(plan.accesses_for(pass).map(|access| access.resource));
            }
            record_barriers(device, list, queue, &barriers)?;
            let group = prepared
                .get(group_index)
                .ok_or(RenderExecutionError::MissingGroupLowering(*group_index))?;
            let encoder = device.begin_render_pass(list, group.begin_info.clone())?;
            let framebuffer = group.begin_info.framebuffer;
            let render_pass = device.framebuffer_desc(framebuffer)?.render_pass;
            let render_area = group.begin_info.render_area;
            let mut failure = None;
            for (subpass, pass) in passes.iter().enumerate() {
                if subpass > 0
                    && let Err(error) = encoder.next_subpass()
                {
                    encoder.end()?;
                    return Err(error.into());
                }
                let context = RenderPassRecordContext {
                    device,
                    pass: *pass,
                    group_index: *group_index,
                    subpass: subpass as u32,
                    framebuffer,
                    render_pass,
                    render_area,
                    encoder: &encoder,
                    resources,
                };
                if let Err(source) = recorder.record_render_pass(&context) {
                    failure = Some(RenderExecutionError::PassRecording {
                        pass: *pass,
                        source,
                    });
                    break;
                }
            }
            let end = encoder.end();
            if let Some(error) = failure {
                end?;
                return Err(error);
            }
            end?;
        }
        QueueWorkItem::StandalonePass(pass) => {
            let Some(pass_desc) = graph.pass(*pass) else {
                return Err(RenderExecutionError::MissingPass(*pass));
            };
            record_item_barriers(
                device,
                list,
                queue,
                plan,
                resources,
                &[*pass],
                seen_barriers,
            )?;
            match pass_desc.kind {
                PassKind::Graphics => {
                    return Err(RenderExecutionError::StandaloneGraphicsPass(*pass));
                }
                PassKind::Compute => {
                    let encoder = device.begin_compute_encoder(list)?;
                    let context = ComputeRecordContext {
                        device,
                        pass: *pass,
                        encoder: &encoder,
                        resources,
                    };
                    let result = recorder.record_compute(&context);
                    let end = encoder.end();
                    if let Err(source) = result {
                        end?;
                        return Err(RenderExecutionError::PassRecording {
                            pass: *pass,
                            source,
                        });
                    }
                    end?;
                }
                PassKind::Transfer => {
                    let encoder = device.begin_transfer_encoder(list)?;
                    let context = TransferRecordContext {
                        pass: *pass,
                        encoder: &encoder,
                        resources,
                    };
                    let auto_resolve =
                        record_transfer_resolves(device, &encoder, graph, plan, resources, *pass);
                    let result = if auto_resolve.is_ok() {
                        recorder.record_transfer(&context)
                    } else {
                        Ok(())
                    };
                    let end = encoder.end();
                    if let Err(error) = auto_resolve {
                        end?;
                        return Err(error);
                    }
                    if let Err(source) = result {
                        end?;
                        return Err(RenderExecutionError::PassRecording {
                            pass: *pass,
                            source,
                        });
                    }
                    end?;
                }
            }
        }
    }
    Ok(())
}

fn record_transfer_resolves(
    device: &Device,
    encoder: &TransferEncoder<'_>,
    graph: &RenderGraph,
    plan: &ExecutionPlan,
    resources: &RenderResources,
    pass: PassId,
) -> Result<(), RenderExecutionError> {
    if graph.pass(pass).is_none() {
        return Err(RenderExecutionError::MissingPass(pass));
    }
    let mut sources = Vec::new();
    let mut targets = Vec::new();
    for access in plan.accesses_for(pass) {
        match access.access {
            ResourceAccess::ResolveSource => sources.push(access.resource),
            ResourceAccess::ResolveTarget => targets.push(access.resource),
            _ => {}
        }
    }
    for (&source_resource, &target_resource) in sources.iter().zip(targets.iter()) {
        let source_gpu = resources
            .get(source_resource)
            .ok_or(RenderExecutionError::MissingGpuResource(source_resource))?;
        let source_texture = source_gpu
            .as_texture()
            .ok_or(RenderExecutionError::ExpectedTexture(source_resource))?;
        let target_gpu = resources
            .get(target_resource)
            .ok_or(RenderExecutionError::MissingGpuResource(target_resource))?;
        let target_texture = target_gpu
            .as_texture()
            .ok_or(RenderExecutionError::ExpectedTexture(target_resource))?;
        let source_desc = device.texture_desc(source_texture)?;
        let target_desc = device.texture_desc(target_texture)?;
        if source_desc.depth_or_layers != target_desc.depth_or_layers {
            return Err(RenderExecutionError::PassRecording {
                pass,
                source: RhiError::InvalidArgument(format!(
                    "transfer resolve pair {source_resource:?} -> {target_resource:?} layer count {} does not match target layer count {}",
                    source_desc.depth_or_layers, target_desc.depth_or_layers
                )),
            });
        }
        let extent = TextureExtent::new(source_desc.width, source_desc.height, 1);
        for layer in 0..array_layers(&source_desc) {
            let resolve = TextureResolve {
                src: TextureSubresourceRegion {
                    texture: source_texture,
                    mip_level: 0,
                    array_layer: layer,
                    origin: TextureOrigin::ZERO,
                    extent,
                },
                dst: TextureSubresourceRegion {
                    texture: target_texture,
                    mip_level: 0,
                    array_layer: layer,
                    origin: TextureOrigin::ZERO,
                    extent,
                },
            };
            encoder
                .resolve_texture(resolve)
                .map_err(|source| RenderExecutionError::PassRecording { pass, source })?;
        }
    }
    Ok(())
}

fn record_item_barriers(
    device: &Device,
    list: CommandListHandle,
    queue: QueueKind,
    plan: &ExecutionPlan,
    resources: &RenderResources,
    passes: &[PassId],
    seen_barriers: &mut BTreeSet<ResourceId>,
) -> Result<(), RenderExecutionError> {
    let mut barriers = Vec::new();
    for &pass in passes {
        for barrier in plan.barriers_before(pass) {
            record_plan_barrier(device, resources, barrier, seen_barriers, &mut barriers)?;
        }
    }
    record_barriers(device, list, queue, &barriers)
}

fn record_plan_barrier(
    device: &Device,
    resources: &RenderResources,
    barrier: &crate::graph::ResourceBarrier,
    seen_barriers: &mut BTreeSet<ResourceId>,
    barriers: &mut Vec<Barrier>,
) -> Result<(), RenderExecutionError> {
    let gpu = resources
        .get(barrier.resource)
        .ok_or(RenderExecutionError::MissingGpuResource(barrier.resource))?;
    match gpu {
        GpuResource::Texture(texture) => {
            let desc = device.texture_desc(texture)?;
            let before = texture_state_for_format(barrier.before, desc.format);
            let after = texture_state_for_format(barrier.after, desc.format);
            let layout_before = if seen_barriers.insert(barrier.resource) {
                device
                    .texture_layouts(texture)?
                    .first()
                    .copied()
                    .unwrap_or(before.layout)
            } else {
                before.layout
            };
            barriers.push(Barrier::Texture(TextureBarrier {
                texture,
                range: SubresourceRange::new(0, desc.mip_levels, 0, array_layers(&desc)),
                sync_before: before.stage,
                sync_after: after.stage,
                access_before: before.access,
                access_after: after.access,
                layout_before,
                layout_after: after.layout,
                flags: BarrierFlags::NONE,
            }));
        }
        GpuResource::Buffer(buffer) => {
            let before = super::buffer_state_for(barrier.before);
            let after = super::buffer_state_for(barrier.after);
            barriers.push(Barrier::Buffer(BufferBarrier {
                buffer,
                offset: 0,
                size: None,
                sync_before: before.stage,
                sync_after: after.stage,
                access_before: before.access,
                access_after: after.access,
            }));
        }
    }
    Ok(())
}

fn record_barriers(
    device: &Device,
    list: CommandListHandle,
    queue: QueueKind,
    barriers: &[Barrier],
) -> Result<(), RenderExecutionError> {
    if barriers.is_empty() {
        return Ok(());
    }
    match queue {
        QueueKind::Transfer => {
            let encoder = device.begin_transfer_encoder(list)?;
            let result = encoder.barrier(barriers);
            let end = encoder.end();
            result?;
            end?;
        }
        QueueKind::Graphics | QueueKind::Compute => {
            let encoder = device.begin_compute_encoder(list)?;
            let result = encoder.barrier(barriers);
            let end = encoder.end();
            result?;
            end?;
        }
    }
    Ok(())
}

fn array_layers(desc: &resonate_rhi::TextureDesc) -> u32 {
    match desc.dimension {
        resonate_rhi::TextureDimension::D3 => 1,
        resonate_rhi::TextureDimension::D1 | resonate_rhi::TextureDimension::D2 => {
            desc.depth_or_layers
        }
    }
}
