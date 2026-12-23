//! Render frame loop coordinating Presenter acquisition/presentation with
//! RenderFrameDriver preparation, cached resources, and command submission.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use resonate_platform::PlatformBackend;
use resonate_rhi::{
    Device, FenceHandle, PresentResult, QueryPoolDesc, QueryPoolHandle, QueryType, RhiError,
};
use thiserror::Error;

use crate::execution::{
    ExecutedCommands, FrameDataPrepareRecorder, GpuResource, PassGpuTiming, PassRecorder,
    RenderError, RenderExecutionError, RenderFrameDriver, RenderQueues, RenderTiming,
    TimingBracket,
};
use crate::graph::{
    ExecutionPlan, GraphError, RenderGraph, ResolutionPlan, ResourceId, ViewportExtent,
};
use crate::presentation::{
    AcquireOutcome, AcquiredFrame, FramePlan, FramePoll, Presenter, PresenterError,
    ResolutionDecision,
};

/// Result of one [`RenderFrameLoop::render_frame`] attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameOutcome {
    WaitForPresent {
        in_flight: u32,
        max_frames_in_flight: u32,
    },
    OutOfDate,
    Presented {
        frame: AcquiredFrame,
        result: PresentResult,
        render_scale: Option<f32>,
        submissions: usize,
        plan: FramePlan,
        started_at: Duration,
    },
}

/// CPU-side timing breakdown for the last presented frame.
///
/// Durations cover host-side phases only; GPU execution time is measured
/// separately with [`RenderFrameLoop::gpu_frame_timing`]. `wait` is the time
/// spent in the host pacing wait, which is where vsync/frame-slot blocking is
/// observed, while `present` covers the queue present call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameTimings {
    pub drain: Duration,
    pub prepare_data: Duration,
    pub plan: Duration,
    pub wait: Duration,
    pub acquire: Duration,
    pub execute: Duration,
    pub present: Duration,
    pub total: Duration,
    pub missed_periods: u32,
    pub late_by: Duration,
}

/// Host-provided frame pacing wait hook. The renderer computes a
/// [`FramePlan`] with a deterministic wait duration; the host translates that
/// into a platform timer wait and reports the monotonic timestamp when the
/// frame actually starts.
pub trait FrameWait {
    fn wait_until(&mut self, plan: FramePlan, now: Duration) -> Duration;
}

/// Deterministic wait hook that performs no sleeping and advances the frame
/// clock directly to the planned start timestamp.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImmediateFrameWait;

impl FrameWait for ImmediateFrameWait {
    fn wait_until(&mut self, plan: FramePlan, _now: Duration) -> Duration {
        plan.scheduled_at
    }
}

/// Errors from frame-loop orchestration.
#[derive(Debug, Error)]
pub enum FrameLoopError {
    #[error("presenter error: {0}")]
    Presenter(#[from] PresenterError),
    #[error("render execution error: {0}")]
    Execution(#[from] RenderExecutionError),
    #[error("frame data error: {0}")]
    Data(#[from] RenderError),
    #[error("RHI error: {0}")]
    Rhi(#[from] RhiError),
    #[error("swapchain has no images for presentation")]
    NoSwapchainImages,
    #[error("render graph error: {0}")]
    Graph(#[from] GraphError),
    #[error("GPU timing slot count must be in [1, 1024], got {0}")]
    InvalidTimingSlotCount(u32),
    #[error("GPU timing is already enabled")]
    TimingAlreadyEnabled,
    #[error("GPU timing still has frames in flight")]
    TimingInFlight,
}

#[derive(Debug)]
struct PendingFrame {
    commands: ExecutedCommands,
    timing_slot: Option<u32>,
    /// Drains already spent waiting for this frame's timing queries.
    timing_retries: u32,
    completion: Option<(FenceHandle, u64)>,
}

/// Number of drains a frame may wait for its GPU timing queries before the
/// sample is dropped. Bounded so a device that never publishes query results
/// cannot retain frame commands.
const MAX_TIMING_RETRIES: u32 = 4;

#[derive(Debug)]
struct FrameTimingState {
    pool: QueryPoolHandle,
    in_use: Vec<bool>,
    /// Queries reserved per ring slot: frame pair plus one pair per work item.
    per_slot: u32,
    /// Work items the ring slot can bracket, derived from the plan pass count.
    pass_capacity: u32,
    last_completed: Option<Duration>,
    /// Per-work-item GPU durations of the frame that produced `last_completed`.
    last_pass_timings: Option<Vec<PassGpuTiming>>,
    generation: u64,
    observed_generation: u64,
}

/// Read one timing slot and release it once the results are settled.
///
/// Returns `false` while the GPU has not published all timestamps of the slot,
/// including every bracket of the recorded frame: the completion fence can
/// signal before the timestamp writes are visible to the host, and resetting
/// the slot at that point would drop or truncate the sample.
fn resolve_timing_slot(
    device: &Device,
    timing: &mut Option<FrameTimingState>,
    slot: u32,
    brackets: &[TimingBracket],
) -> Result<bool, FrameLoopError> {
    let Some(state) = timing.as_mut() else {
        return Ok(true);
    };
    let frequency = device.caps().timestamp_frequency_hz;
    if frequency == 0 {
        return Ok(false);
    }
    let base = slot * state.per_slot;
    let requested = 2 + u32::try_from(brackets.len())
        .unwrap_or(u32::MAX / 2)
        .saturating_mul(2);
    let count = requested.min(state.per_slot);
    let results = device.query_pool_results(state.pool, base, count)?;
    let (Some(start), Some(end)) = (results[0], results[1]) else {
        return Ok(false);
    };
    let mut pass_samples = Vec::with_capacity(brackets.len());
    for (index, bracket) in brackets.iter().enumerate() {
        let begin = results.get(2 + index * 2).copied().flatten();
        let finish = results.get(3 + index * 2).copied().flatten();
        let (Some(begin), Some(finish)) = (begin, finish) else {
            return Ok(false);
        };
        if finish < begin {
            return Ok(false);
        }
        let ticks = finish - begin;
        let total_nanos = u128::from(ticks).saturating_mul(1_000_000_000) / u128::from(frequency);
        pass_samples.push(PassGpuTiming {
            name: bracket.name.clone(),
            kind: bracket.kind,
            passes: bracket.passes.clone(),
            duration: Duration::new(
                (total_nanos / 1_000_000_000).min(u128::from(u64::MAX)) as u64,
                (total_nanos % 1_000_000_000) as u32,
            ),
        });
    }
    let _ = device.reset_query_pool(state.pool, base, state.per_slot);
    if end >= start {
        let ticks = u128::from(end - start);
        let total_nanos = ticks.saturating_mul(1_000_000_000) / u128::from(frequency);
        let seconds = (total_nanos / 1_000_000_000).min(u128::from(u64::MAX)) as u64;
        let nanos = (total_nanos % 1_000_000_000) as u32;
        state.last_completed = Some(Duration::new(seconds, nanos));
        state.last_pass_timings = (!pass_samples.is_empty()).then_some(pass_samples);
        state.generation = state.generation.saturating_add(1);
    }
    if let Some(used) = state.in_use.get_mut(slot as usize) {
        *used = false;
    }
    Ok(true)
}

fn release_timing_slot(timing: &mut Option<FrameTimingState>, slot: u32) {
    if let Some(state) = timing.as_mut()
        && let Some(used) = state.in_use.get_mut(slot as usize)
    {
        *used = false;
    }
}

/// Reset a timing slot whose frame was destroyed without producing a usable
/// sample. Without this a later frame reuses written-but-unreset timestamp
/// queries, which Vulkan validation and some drivers reject.
fn reset_timing_slot(
    device: &Device,
    timing: &Option<FrameTimingState>,
    slot: u32,
) -> Result<(), FrameLoopError> {
    if let Some(state) = timing.as_ref() {
        let base = slot * state.per_slot;
        device.reset_query_pool(state.pool, base, state.per_slot)?;
    }
    Ok(())
}

/// Frame wait hook backed by a `resonate-platform` backend.
///
/// The scheduled wait is forwarded to [`PlatformBackend::wait_events`] so the
/// call is interruptible by platform events and uses the backend's native wait
/// primitive. The returned start timestamp comes from the platform monotonic
/// clock, which must match the clock domain used for the `now` values passed
/// to [`RenderFrameLoop::render_frame_with_wait`].
#[derive(Debug, Clone, Copy)]
pub struct PlatformFrameWait<'a, P: PlatformBackend + ?Sized> {
    platform: &'a P,
}

impl<'a, P: PlatformBackend + ?Sized> PlatformFrameWait<'a, P> {
    pub fn new(platform: &'a P) -> Self {
        Self { platform }
    }

    /// Current platform monotonic timestamp as a `Duration`.
    pub fn now(&self) -> Duration {
        self.platform.mono_now().as_duration()
    }
}

impl<P: PlatformBackend + ?Sized> FrameWait for PlatformFrameWait<'_, P> {
    fn wait_until(&mut self, plan: FramePlan, _now: Duration) -> Duration {
        if !plan.wait.is_zero() {
            let _woken = self.platform.wait_events(plan.wait);
        }
        self.platform.mono_now().as_duration()
    }
}

/// Owns a Presenter and RenderFrameDriver and runs the per-frame
/// acquire -> prepare -> execute -> present sequence, keeping completion fences
/// alive with their submitted commands until drained.
#[derive(Debug)]
pub struct RenderFrameLoop {
    presenter: Presenter,
    driver: RenderFrameDriver,
    present_resource: ResourceId,
    base_external: BTreeMap<ResourceId, GpuResource>,
    pending_frames: Vec<PendingFrame>,
    timing: Option<FrameTimingState>,
    last_frame_timings: Option<FrameTimings>,
}

impl RenderFrameLoop {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &Device,
        presenter: Presenter,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        base_external: BTreeMap<ResourceId, GpuResource>,
        present_resource: ResourceId,
    ) -> Result<Self, FrameLoopError> {
        let images = device.swapchain_images(presenter.swapchain())?;
        let first = *images.first().ok_or(FrameLoopError::NoSwapchainImages)?;
        let mut initial_external = base_external.clone();
        initial_external.insert(present_resource, GpuResource::Texture(first));
        let driver = RenderFrameDriver::new(device, graph, plan, resolution, &initial_external)?;
        Ok(Self {
            presenter,
            driver,
            present_resource,
            base_external,
            pending_frames: Vec::new(),
            timing: None,
            last_frame_timings: None,
        })
    }

    pub fn presenter(&self) -> &Presenter {
        &self.presenter
    }

    pub fn presenter_mut(&mut self) -> &mut Presenter {
        &mut self.presenter
    }

    pub fn driver(&self) -> &RenderFrameDriver {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut RenderFrameDriver {
        &mut self.driver
    }

    pub fn base_external(&self) -> &BTreeMap<ResourceId, GpuResource> {
        &self.base_external
    }

    pub fn base_external_mut(&mut self) -> &mut BTreeMap<ResourceId, GpuResource> {
        &mut self.base_external
    }

    pub fn present_resource(&self) -> ResourceId {
        self.present_resource
    }

    pub fn pending_command_count(&self) -> usize {
        self.pending_frames.len()
    }

    pub fn is_gpu_timing_enabled(&self) -> bool {
        self.timing.is_some()
    }

    /// Last completed GPU frame duration measured with timestamp queries.
    pub fn gpu_frame_timing(&self) -> Option<Duration> {
        self.timing.as_ref().and_then(|state| state.last_completed)
    }

    /// Per-work-item GPU durations of the frame that produced the latest
    /// completed frame sample, in recording order.
    ///
    /// `None` before the first sample settles, when timing is disabled, or when
    /// the frame recorded no per-pass brackets.
    pub fn last_pass_timings(&self) -> Option<&[PassGpuTiming]> {
        self.timing
            .as_ref()
            .and_then(|state| state.last_pass_timings.as_deref())
    }

    /// Monotonic counter incremented whenever a new GPU timing sample settles.
    /// Hosts use it to accumulate each sample exactly once.
    pub fn gpu_timing_generation(&self) -> u64 {
        self.timing.as_ref().map_or(0, |state| state.generation)
    }

    /// CPU-side timing breakdown captured for the most recently presented frame.
    pub fn last_frame_timings(&self) -> Option<FrameTimings> {
        self.last_frame_timings
    }

    /// Enable per-frame GPU timestamp queries using a ring of `slot_count`
    /// query pairs. Frames that find all slots in use skip timing.
    ///
    /// Each ring slot additionally holds one timestamp pair per plan pass, so a
    /// frame reports per-work-item GPU durations together with the frame total.
    pub fn enable_gpu_timing(
        &mut self,
        device: &Device,
        slot_count: u32,
    ) -> Result<(), FrameLoopError> {
        if self.timing.is_some() {
            return Err(FrameLoopError::TimingAlreadyEnabled);
        }
        if !(1..=1024).contains(&slot_count) {
            return Err(FrameLoopError::InvalidTimingSlotCount(slot_count));
        }
        if device.caps().timestamp_frequency_hz == 0 {
            return Err(RhiError::UnsupportedFeature {
                feature: "GPU timestamp queries",
            }
            .into());
        }
        let pass_capacity = u32::try_from(self.driver.plan().passes().len())
            .unwrap_or(u32::MAX)
            .max(1);
        let per_slot = pass_capacity
            .checked_add(1)
            .and_then(|slots| slots.checked_mul(2))
            .ok_or(FrameLoopError::InvalidTimingSlotCount(slot_count))?;
        let count = slot_count
            .checked_mul(per_slot)
            .ok_or(FrameLoopError::InvalidTimingSlotCount(slot_count))?;
        let pool = device.create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count,
            ..Default::default()
        })?;
        // Timestamp queries must be unavailable before their first write; later
        // samples reset their own slot after the host reads the results.
        if let Err(error) = device.reset_query_pool(pool, 0, count) {
            let _ = device.destroy_query_pool(pool);
            return Err(error.into());
        }
        self.timing = Some(FrameTimingState {
            pool,
            in_use: vec![false; slot_count as usize],
            per_slot,
            pass_capacity,
            last_completed: None,
            last_pass_timings: None,
            generation: 0,
            observed_generation: 0,
        });
        Ok(())
    }

    /// Grow the timing query ring when the driver plan exposes more passes than
    /// the current ring can bracket. A plan swap requires draining in-flight
    /// frames before the old pool is destroyed, so slot counts stay unchanged.
    fn ensure_timing_capacity(&mut self, device: &Device) -> Result<(), FrameLoopError> {
        let Some(state) = self.timing.as_ref() else {
            return Ok(());
        };
        let pass_count = u32::try_from(self.driver.plan().passes().len()).unwrap_or(u32::MAX);
        if pass_count <= state.pass_capacity {
            return Ok(());
        }
        let slot_count = u32::try_from(state.in_use.len()).unwrap_or(1).max(1);
        let pool = state.pool;
        self.drain_all_pending(device)?;
        device.destroy_query_pool(pool)?;
        self.timing = None;
        self.enable_gpu_timing(device, slot_count)
    }

    /// Disable GPU timing and destroy its query pool. Fails while any frame
    /// with a timing record is still in flight.
    pub fn disable_gpu_timing(&mut self, device: &Device) -> Result<(), FrameLoopError> {
        let Some(state) = self.timing.as_ref() else {
            return Ok(());
        };
        let pool = state.pool;
        self.drain_pending(device)?;
        if self
            .pending_frames
            .iter()
            .any(|pending| pending.timing_slot.is_some())
        {
            return Err(FrameLoopError::TimingInFlight);
        }
        device.destroy_query_pool(pool)?;
        self.timing = None;
        Ok(())
    }

    /// Drain completed frame commands and return the latest GPU frame timing.
    pub fn poll_gpu_timing(&mut self, device: &Device) -> Result<Option<Duration>, FrameLoopError> {
        self.drain_pending(device)?;
        Ok(self.gpu_frame_timing())
    }

    /// Drain completed frames and feed each newly completed GPU frame time to
    /// the dynamic resolution controller together with `cpu_frame_time`.
    ///
    /// Returns `None` when no new GPU timing sample completed since the last
    /// call, or when GPU timing is not enabled.
    pub fn observe_gpu_timing(
        &mut self,
        device: &Device,
        cpu_frame_time: Duration,
    ) -> Result<Option<ResolutionDecision>, FrameLoopError> {
        self.drain_pending(device)?;
        let (generation, gpu_frame_time) = match self.timing.as_ref() {
            Some(state)
                if state.generation > state.observed_generation
                    && state.last_completed.is_some() =>
            {
                (state.generation, state.last_completed)
            }
            _ => return Ok(None),
        };
        let Some(gpu_frame_time) = gpu_frame_time else {
            return Ok(None);
        };
        if let Some(state) = self.timing.as_mut() {
            state.observed_generation = generation;
        }
        Ok(self
            .presenter
            .observe_frame_times(gpu_frame_time, cpu_frame_time)?)
    }

    /// Drain completed frames and feed dynamic resolution feedback with the
    /// best signal this device exposes.
    ///
    /// Timestamp samples are preferred. Devices that never publish one (queries
    /// unsupported, or the driver silently writes nothing) fall back to the
    /// measured frame interval, which is the only portable signal left. The
    /// fallback stops as soon as a real GPU sample exists so the controller's
    /// history never mixes the two units.
    pub fn observe_frame_feedback(
        &mut self,
        device: &Device,
        cpu_frame_time: Duration,
        frame_interval: Option<Duration>,
    ) -> Result<Option<ResolutionDecision>, FrameLoopError> {
        self.drain_pending(device)?;
        let sample = match self.timing.as_ref() {
            Some(state) if state.generation > state.observed_generation => {
                state.last_completed.map(|time| (state.generation, time))
            }
            _ => None,
        };
        if let Some((generation, gpu_frame_time)) = sample {
            if let Some(state) = self.timing.as_mut() {
                state.observed_generation = generation;
            }
            return Ok(self
                .presenter
                .observe_frame_times(gpu_frame_time, cpu_frame_time)?);
        }
        let never_published = self
            .timing
            .as_ref()
            .is_none_or(|state| state.last_completed.is_none());
        match frame_interval {
            Some(interval) if never_published => Ok(self
                .presenter
                .observe_frame_interval(interval, cpu_frame_time)?),
            _ => Ok(None),
        }
    }

    /// Run one frame through pacing, acquisition, FrameData preparation,
    /// cached graph execution, and presentation with a completion fence.
    pub fn render_frame(
        &mut self,
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        now: Duration,
        prepare_recorder: &mut dyn FrameDataPrepareRecorder,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<FrameOutcome, FrameLoopError> {
        let mut wait = ImmediateFrameWait;
        self.render_frame_with_wait(
            device,
            queues,
            graph,
            now,
            &mut wait,
            prepare_recorder,
            pass_recorder,
        )
    }

    /// Run one frame using a host-provided pacing wait hook. The hook is
    /// called when the frame plan requires a non-zero wait and returns the
    /// monotonic frame start timestamp reported in [`FrameOutcome::Presented`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_with_wait(
        &mut self,
        device: &Device,
        queues: RenderQueues,
        graph: &RenderGraph,
        now: Duration,
        waiter: &mut dyn FrameWait,
        prepare_recorder: &mut dyn FrameDataPrepareRecorder,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<FrameOutcome, FrameLoopError> {
        let frame_started = Instant::now();
        self.ensure_timing_capacity(device)?;
        self.drain_pending(device)?;
        let drain = frame_started.elapsed();
        let prepare_started = Instant::now();
        self.driver
            .prepare_frame_data(prepare_recorder)
            .map_err(FrameLoopError::Data)?;
        let prepare_data = prepare_started.elapsed();
        if self.presenter.needs_recreate() {
            return Ok(FrameOutcome::OutOfDate);
        }
        let plan_started = Instant::now();
        let plan = match self.presenter.plan_frame(now)? {
            FramePoll::WaitForPresent {
                in_flight,
                max_frames_in_flight,
            } => {
                return Ok(FrameOutcome::WaitForPresent {
                    in_flight,
                    max_frames_in_flight,
                });
            }
            FramePoll::Start(plan) => plan,
        };
        let plan_time = plan_started.elapsed();
        let wait_started = Instant::now();
        let started_at = if plan.wait.is_zero() {
            now
        } else {
            waiter.wait_until(plan, now)
        };
        let wait = wait_started.elapsed();
        let acquire_started = Instant::now();
        let acquired = match self.presenter.acquire_frame(device) {
            Ok(AcquireOutcome::Acquired(frame)) => frame,
            Ok(AcquireOutcome::OutOfDate) => return Ok(FrameOutcome::OutOfDate),
            Err(PresenterError::FrameStillInFlight { .. }) => {
                return Ok(FrameOutcome::WaitForPresent {
                    in_flight: self.presenter.pacer().in_flight(),
                    max_frames_in_flight: self.presenter.pacer().config().max_frames_in_flight,
                });
            }
            Err(error) => return Err(error.into()),
        };
        let acquire = acquire_started.elapsed();
        let mut external = self.base_external.clone();
        external.insert(
            self.present_resource,
            GpuResource::Texture(acquired.texture),
        );
        let timing_slot = self.timing.as_mut().and_then(|state| {
            let slot = state.in_use.iter().position(|used| !used)? as u32;
            state.in_use[slot as usize] = true;
            Some(slot)
        });
        let timing = timing_slot.zip(self.timing.as_ref()).map(|(slot, state)| {
            let base = slot * state.per_slot;
            RenderTiming {
                query_pool: state.pool,
                start_query: base,
                end_query: base + 1,
                pass_base_query: Some(base + 2),
            }
        });
        let present_swapchain = self.presenter.swapchain();
        let execute_started = Instant::now();
        let commands = match self.driver.execute_with_timing_and_presentation(
            device,
            queues,
            graph,
            &external,
            pass_recorder,
            timing,
            Some(present_swapchain),
        ) {
            Ok(commands) => commands,
            Err(error) => {
                if let Some(slot) = timing_slot {
                    release_timing_slot(&mut self.timing, slot);
                }
                let _ = self.presenter.abandon_frame(device);
                return Err(error.into());
            }
        };
        let execute = execute_started.elapsed();
        let submissions = commands.submissions().len();
        let completion = commands.completion_fence();
        let present_started = Instant::now();
        let present_result = match completion {
            Some((fence, value)) => {
                match self
                    .presenter
                    .present_frame_with_fence(device, fence, value)
                {
                    Ok(result) => result,
                    Err(error) => {
                        if let Some(slot) = timing_slot {
                            release_timing_slot(&mut self.timing, slot);
                        }
                        let _ = commands.destroy(device);
                        return Err(error.into());
                    }
                }
            }
            None => match self.presenter.present_frame(device) {
                Ok(result) => result,
                Err(error) => {
                    if let Some(slot) = timing_slot {
                        release_timing_slot(&mut self.timing, slot);
                    }
                    let _ = commands.destroy(device);
                    return Err(error.into());
                }
            },
        };
        let present = present_started.elapsed();
        self.last_frame_timings = Some(FrameTimings {
            drain,
            prepare_data,
            plan: plan_time,
            wait,
            acquire,
            execute,
            present,
            total: frame_started.elapsed(),
            missed_periods: plan.missed_periods,
            late_by: plan.late_by,
        });
        self.pending_frames.push(PendingFrame {
            commands,
            timing_slot,
            timing_retries: 0,
            completion,
        });
        Ok(FrameOutcome::Presented {
            frame: acquired,
            result: present_result,
            render_scale: self.presenter.render_scale(),
            submissions,
            plan,
            started_at,
        })
    }

    fn drain_pending(&mut self, device: &Device) -> Result<(), FrameLoopError> {
        self.drain_pending_inner(device, false)
    }

    fn drain_all_pending(&mut self, device: &Device) -> Result<(), FrameLoopError> {
        self.drain_pending_inner(device, true)
    }

    fn drain_pending_inner(
        &mut self,
        device: &Device,
        require_complete: bool,
    ) -> Result<(), FrameLoopError> {
        let completed = if require_complete {
            self.presenter.wait_frame_completions(device)?;
            usize::MAX
        } else {
            self.presenter.poll_frame_completions(device)?
        };
        let mut pending = std::mem::take(&mut self.pending_frames);
        let mut first_error = None;
        if require_complete {
            for frame in pending {
                let mut needs_reset = false;
                if let Some(slot) = frame.timing_slot {
                    match resolve_timing_slot(
                        device,
                        &mut self.timing,
                        slot,
                        frame.commands.timing_brackets(),
                    ) {
                        Ok(true) => {}
                        Ok(false) => {
                            release_timing_slot(&mut self.timing, slot);
                            needs_reset = true;
                        }
                        Err(error) => {
                            release_timing_slot(&mut self.timing, slot);
                            needs_reset = true;
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if let Err(error) = frame.commands.destroy(device)
                    && first_error.is_none()
                {
                    first_error = Some(error.into());
                }
                if needs_reset
                    && let Err(error) =
                        reset_timing_slot(device, &self.timing, frame.timing_slot.unwrap_or(0))
                    && first_error.is_none()
                {
                    first_error = Some(error);
                }
            }
        } else {
            let mut credits = completed;
            let mut remaining = Vec::with_capacity(pending.len());
            for mut frame in pending.drain(..) {
                let ready = match frame.completion {
                    Some(_) if credits > 0 => {
                        credits -= 1;
                        true
                    }
                    Some(_) => false,
                    None => true,
                };
                if !ready {
                    remaining.push(frame);
                    continue;
                }
                let mut needs_reset = false;
                if let Some(slot) = frame.timing_slot {
                    match resolve_timing_slot(
                        device,
                        &mut self.timing,
                        slot,
                        frame.commands.timing_brackets(),
                    ) {
                        Ok(true) => {}
                        Ok(false) if frame.timing_retries < MAX_TIMING_RETRIES => {
                            frame.timing_retries += 1;
                            remaining.push(frame);
                            continue;
                        }
                        Ok(false) => {
                            release_timing_slot(&mut self.timing, slot);
                            needs_reset = true;
                        }
                        Err(error) => {
                            release_timing_slot(&mut self.timing, slot);
                            needs_reset = true;
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if let Err(error) = frame.commands.destroy(device)
                    && first_error.is_none()
                {
                    first_error = Some(error.into());
                }
                if needs_reset
                    && let Err(error) =
                        reset_timing_slot(device, &self.timing, frame.timing_slot.unwrap_or(0))
                    && first_error.is_none()
                {
                    first_error = Some(error);
                }
            }
            self.pending_frames = remaining;
        }
        self.driver.drain_retired(device);
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }

    /// Update the internal render resolution while keeping the current
    /// swapchain target. Cached graph objects are rebuilt only if the
    /// resolution plan changes.
    pub fn set_resolution(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        resolution: &ResolutionPlan,
    ) -> Result<bool, FrameLoopError> {
        let images = device.swapchain_images(self.presenter.swapchain())?;
        let first = *images.first().ok_or(FrameLoopError::NoSwapchainImages)?;
        let mut external = self.base_external.clone();
        external.insert(self.present_resource, GpuResource::Texture(first));
        let changed = self
            .driver
            .set_resolution(device, graph, resolution, &external)?;
        if changed {
            self.drain_pending(device)?;
        }
        Ok(changed)
    }

    /// Feed GPU/CPU frame times to the Presenter dynamic resolution
    /// controller and return its decision.
    pub fn observe_frame_times(
        &mut self,
        gpu_frame_time: Duration,
        cpu_frame_time: Duration,
    ) -> Result<Option<ResolutionDecision>, FrameLoopError> {
        Ok(self
            .presenter
            .observe_frame_times(gpu_frame_time, cpu_frame_time)?)
    }

    /// Wait for every in-flight frame and release its recorded commands.
    ///
    /// Required before destroying objects that recorded command lists may still
    /// reference, such as the descriptor views of replaced render targets.
    pub fn finish_pending_frames(&mut self, device: &Device) -> Result<(), FrameLoopError> {
        self.drain_all_pending(device)
    }

    /// Map the current dynamic resolution scale onto `base_extent` and apply
    /// the resulting internal resolution plan.
    pub fn apply_render_scale(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        base_extent: ViewportExtent,
    ) -> Result<bool, FrameLoopError> {
        let scale = self.presenter.render_scale().unwrap_or(1.0);
        let width =
            ((base_extent.width as f32 * scale).round() as u32).clamp(1, base_extent.width.max(1));
        let height = ((base_extent.height as f32 * scale).round() as u32)
            .clamp(1, base_extent.height.max(1));
        let resolution =
            graph.resolve_with_caps(ViewportExtent { width, height }, &device.caps())?;
        self.set_resolution(device, graph, &resolution)
    }

    /// Recreate the presenting swapchain after releasing cached views and
    /// render-pass objects that reference old swapchain images. The pass
    /// recorder releases graphics pipelines bound to cached render passes
    /// after all frames have completed and before those passes are destroyed.
    pub fn recreate(
        &mut self,
        device: &Device,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<resonate_rhi::SwapchainInfo, FrameLoopError> {
        self.drain_all_pending(device)?;
        self.driver.drain_retired(device);
        pass_recorder.release_graphics_pipelines(device)?;
        self.driver.release_render_pass_objects(device)?;
        Ok(self.presenter.recreate(device)?)
    }

    /// Resize the presenting surface and recreate its swapchain, releasing
    /// cached swapchain image views first.
    pub fn resize(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<resonate_rhi::SwapchainInfo, FrameLoopError> {
        self.drain_all_pending(device)?;
        self.driver.drain_retired(device);
        pass_recorder.release_graphics_pipelines(device)?;
        self.driver.release_render_pass_objects(device)?;
        Ok(self.presenter.resize(device, width, height)?)
    }

    /// Resize the presenting surface, recreate its swapchain, and rebuild the
    /// driver resolution plan for the new swapchain extent.
    pub fn resize_and_resolve(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        width: u32,
        height: u32,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<resonate_rhi::SwapchainInfo, FrameLoopError> {
        let info = self.resize(device, width, height, pass_recorder)?;
        let resolution = graph.resolve_with_caps(
            ViewportExtent {
                width: info.width,
                height: info.height,
            },
            &device.caps(),
        )?;
        self.set_resolution(device, graph, &resolution)?;
        self.driver.drain_retired(device);
        Ok(info)
    }

    /// Wait for outstanding frames, release pass-recorder pipelines and cached
    /// objects, then shut down the swapchain and surface.
    pub fn destroy(
        mut self,
        device: &Device,
        pass_recorder: &mut dyn PassRecorder,
    ) -> Result<(), FrameLoopError> {
        // Do not tear down cached resources or presentation objects while a
        // completion fence still reports GPU work in flight.
        self.drain_all_pending(device)?;
        let Self {
            mut presenter,
            driver,
            mut timing,
            ..
        } = self;
        let mut first_error = None;
        if let Some(state) = timing.take()
            && let Err(error) = device.destroy_query_pool(state.pool)
            && first_error.is_none()
        {
            first_error = Some(error.into());
        }
        if let Err(error) = pass_recorder.release_graphics_pipelines(device)
            && first_error.is_none()
        {
            first_error = Some(error.into());
        }
        if let Err(error) = driver.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error.into());
        }
        if let Err(error) = presenter.shutdown(device)
            && first_error.is_none()
        {
            first_error = Some(error.into());
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }
}
