//! Per-plan frame driver combining FrameData preparation, cached GPU objects,
//! and command recording.

use std::collections::BTreeMap;

use resonate_rhi::{Device, RhiError, SwapchainHandle};

use crate::graph::{ExecutionPlan, FrameDataStorage, RenderGraph, ResolutionPlan, ResourceId};

use super::{
    ExecutedCommands, FrameDataPrepareRecorder, GpuResource, PassRecorder, RenderError,
    RenderExecutionError, RenderExecutor, RenderFrameCache, RenderQueues, RenderTiming,
    prepare_frame_data,
};

/// Stateful per-plan driver. Call [`Self::prepare_frame_data`] before
/// [`Self::execute`] on every frame; external bindings and resolution changes
/// rebuild the cached GPU objects transactionally.
#[derive(Debug)]
pub struct RenderFrameDriver {
    plan: ExecutionPlan,
    resolution: ResolutionPlan,
    frame_data: FrameDataStorage,
    cache: RenderFrameCache,
}

impl RenderFrameDriver {
    pub fn new(
        device: &Device,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<Self, RenderExecutionError> {
        let frame_data = FrameDataStorage::new(plan.frame_data()).map_err(RenderError::from)?;
        let mut cache = RenderFrameCache::new(device, graph, plan, resolution, external)?;
        cache.set_defer_retirement(true);
        Ok(Self {
            plan: plan.clone(),
            resolution: resolution.clone(),
            frame_data,
            cache,
        })
    }

    pub fn plan(&self) -> &ExecutionPlan {
        &self.plan
    }

    pub fn resolution(&self) -> &ResolutionPlan {
        &self.resolution
    }

    pub fn frame_data(&self) -> &FrameDataStorage {
        &self.frame_data
    }

    pub fn cache(&self) -> &RenderFrameCache {
        &self.cache
    }

    /// Reset and run all FrameData preparation passes for the next frame,
    /// then freeze the storage for command recording.
    pub fn prepare_frame_data(
        &mut self,
        recorder: &mut dyn FrameDataPrepareRecorder,
    ) -> Result<(), RenderError> {
        self.frame_data.reset();
        prepare_frame_data(&self.plan, &mut self.frame_data, recorder)
    }

    /// Update the viewport resolution and rebuild cached objects if needed.
    pub fn set_resolution(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<bool, RenderExecutionError> {
        let changed = self
            .cache
            .update(device, graph, &self.plan, resolution, external)?;
        if changed {
            self.resolution = resolution.clone();
        }
        Ok(changed)
    }

    /// Record and submit one frame using the prepared FrameData and cached
    /// GPU objects. Fails until [`Self::prepare_frame_data`] has frozen the
    /// frame data storage.
    pub fn execute(
        &mut self,
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        self.execute_with_timing(device, queues, graph, external, recorder, None)
    }

    /// Execute one cached frame with an optional GPU timestamp query pair.
    pub fn execute_with_timing(
        &mut self,
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        self.execute_with_timing_and_presentation(
            device, queues, graph, external, recorder, timing, None,
        )
    }

    /// Execute one cached frame with optional GPU timing and swapchain
    /// presentation synchronization.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_with_timing_and_presentation(
        &mut self,
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        external: &BTreeMap<ResourceId, GpuResource>,
        recorder: &mut dyn PassRecorder,
        timing: Option<RenderTiming>,
        present_swapchain: Option<SwapchainHandle>,
    ) -> Result<ExecutedCommands, RenderExecutionError> {
        if !self.frame_data.is_frozen() {
            return Err(RenderExecutionError::FrameDataNotPrepared);
        }
        self.cache
            .update(device, graph, &self.plan, &self.resolution, external)?;
        RenderExecutor::execute_cached_with_timing_and_presentation(
            device,
            queues,
            graph,
            &self.plan,
            &self.cache,
            recorder,
            timing,
            present_swapchain,
        )
    }

    /// Release render-pass-bound objects while retaining owned resources, for
    /// example before the presenting swapchain is recreated.
    pub fn release_render_pass_objects(&mut self, device: &Device) -> Result<(), RhiError> {
        self.cache.release_render_pass_objects(device)
    }

    /// Destroy retired cache objects after all GPU frames that could still
    /// reference them have completed.
    pub fn drain_retired(&mut self, device: &Device) {
        self.cache.drain_retired(device);
    }

    pub fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut cache = self.cache;
        cache.destroy(device)
    }
}
