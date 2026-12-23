//! Presentation coordinator tying frame pacing and dynamic resolution to RHI
//! surface/swapchain lifecycle operations.

use std::time::Duration;

use resonate_rhi::{
    AcquireResult, Device, FenceHandle, PresentResult, QueueHandle, QueueKind, RhiError,
    SurfaceDesc, SurfaceHandle, SwapchainDesc, SwapchainHandle, SwapchainInfo, TextureHandle,
};
use thiserror::Error;

use crate::presentation::{
    DynamicResolutionConfig, DynamicResolutionController, DynamicResolutionError, FramePacer,
    FramePacerConfig, FramePacingError, FramePlan, FrameStartDecision, ResolutionDecision,
};

/// One acquired swapchain image ready for rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcquiredFrame {
    pub image_index: u32,
    pub texture: TextureHandle,
    pub suboptimal: bool,
}

/// GPU completion fence associated with a presented frame. The fence must be
/// signaled by the caller's queue submission before the swapchain image (and
/// frame slot) can be recycled on recreation or shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFrameCompletion {
    pub image_index: u32,
    pub fence: FenceHandle,
    pub value: u64,
}

/// Outcome of acquiring the next swapchain image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireOutcome {
    Acquired(AcquiredFrame),
    OutOfDate,
}

/// Outcome of requesting the start of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramePoll {
    WaitForPresent {
        in_flight: u32,
        max_frames_in_flight: u32,
    },
    Start(FramePlan),
}

/// Errors from presentation coordination.
#[derive(Debug, Error)]
pub enum PresenterError {
    #[error("frame pacing error: {0}")]
    Pacing(#[from] FramePacingError),
    #[error("dynamic resolution error: {0}")]
    Resolution(#[from] DynamicResolutionError),
    #[error("RHI error: {0}")]
    Rhi(#[from] RhiError),
    #[error("presentation requires a Graphics queue, got {0:?}")]
    InvalidQueue(QueueKind),
    #[error("a frame is already prepared for presentation")]
    FramePrepared,
    #[error("a frame pacing plan is already pending image acquisition")]
    FramePlanPending,
    #[error("no frame pacing plan is pending image acquisition")]
    NoFramePlan,
    #[error("no frame is prepared for presentation")]
    NoPreparedFrame,
    #[error("surface or swapchain is out-of-date; recreate before starting a frame")]
    NeedsRecreate,
    #[error("cannot resize or recreate while a frame is prepared or being acquired")]
    FrameInProgress,
    #[error(
        "recreate must keep surface {expected:?}, but the new swapchain description uses {actual:?}"
    )]
    SwapchainSurfaceMismatch {
        expected: SurfaceHandle,
        actual: SurfaceHandle,
    },
    #[error("presenter has been shut down")]
    Shutdown,
    #[error("frame completion fence value must be greater than zero, got {value}")]
    InvalidFenceValue { value: u64 },
    #[error(
        "frame for image {image_index} is still in flight on fence {fence:?} (requested {requested}, completed {completed})"
    )]
    FrameStillInFlight {
        image_index: u32,
        fence: FenceHandle,
        requested: u64,
        completed: u64,
    },
}

/// Owns a surface/swapchain and coordinates frame pacing, acquisition, present,
/// recreation, and optional dynamic resolution feedback.
#[derive(Debug)]
pub struct Presenter {
    surface: SurfaceHandle,
    swapchain: SwapchainHandle,
    queue: QueueHandle,
    swapchain_desc: SwapchainDesc,
    info: SwapchainInfo,
    pacer: FramePacer,
    resolution: Option<DynamicResolutionController>,
    slot_reserved: bool,
    prepared: Option<AcquiredFrame>,
    pending_completions: Vec<PendingFrameCompletion>,
    next_image_index: u32,
    needs_recreate: bool,
    shutdown: bool,
}

impl Presenter {
    /// Create a surface from `surface_desc` and a swapchain from `swapchain_desc`.
    /// `swapchain_desc.surface` is overwritten with the newly created surface.
    pub fn new(
        device: &Device,
        queue: QueueHandle,
        surface_desc: SurfaceDesc,
        mut swapchain_desc: SwapchainDesc,
        pacer_config: FramePacerConfig,
        resolution_config: Option<DynamicResolutionConfig>,
    ) -> Result<Self, PresenterError> {
        let queue_kind = device.queue_kind(queue)?;
        if queue_kind != QueueKind::Graphics {
            return Err(PresenterError::InvalidQueue(queue_kind));
        }
        let pacer = FramePacer::new(pacer_config)?;
        let resolution = resolution_config
            .map(DynamicResolutionController::new)
            .transpose()?;
        let surface = device.create_surface(surface_desc)?;
        swapchain_desc.surface = surface;
        let swapchain = match device.create_swapchain(swapchain_desc.clone()) {
            Ok(swapchain) => swapchain,
            Err(error) => {
                let _ = device.destroy_surface(surface);
                return Err(error.into());
            }
        };
        let info = match device.swapchain_info(swapchain) {
            Ok(info) => info,
            Err(error) => {
                let _ = device.destroy_swapchain(swapchain);
                let _ = device.destroy_surface(surface);
                return Err(error.into());
            }
        };
        Ok(Self {
            surface,
            swapchain,
            queue,
            swapchain_desc,
            info,
            pacer,
            resolution,
            slot_reserved: false,
            prepared: None,
            pending_completions: Vec::new(),
            next_image_index: 0,
            needs_recreate: false,
            shutdown: false,
        })
    }

    pub fn surface(&self) -> SurfaceHandle {
        self.surface
    }

    pub fn swapchain(&self) -> SwapchainHandle {
        self.swapchain
    }

    pub fn queue(&self) -> QueueHandle {
        self.queue
    }

    pub fn info(&self) -> SwapchainInfo {
        self.info
    }

    pub fn swapchain_desc(&self) -> &SwapchainDesc {
        &self.swapchain_desc
    }

    pub fn needs_recreate(&self) -> bool {
        self.needs_recreate
    }

    pub fn prepared_frame(&self) -> Option<AcquiredFrame> {
        self.prepared
    }

    pub fn pending_frame_completions(&self) -> &[PendingFrameCompletion] {
        &self.pending_completions
    }

    pub fn pacer(&self) -> &FramePacer {
        &self.pacer
    }

    pub fn resolution_controller(&self) -> Option<&DynamicResolutionController> {
        self.resolution.as_ref()
    }

    /// Current render scale from the dynamic resolution controller, if enabled.
    pub fn render_scale(&self) -> Option<f32> {
        self.resolution
            .as_ref()
            .map(DynamicResolutionController::scale)
    }

    /// Ask the frame pacer whether a frame may start now.
    pub fn plan_frame(&mut self, now: Duration) -> Result<FramePoll, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        if self.needs_recreate {
            return Err(PresenterError::NeedsRecreate);
        }
        if self.prepared.is_some() {
            return Err(PresenterError::FramePrepared);
        }
        if self.slot_reserved {
            return Err(PresenterError::FramePlanPending);
        }
        match self.pacer.begin_frame(now) {
            FrameStartDecision::WaitForPresent {
                in_flight,
                max_frames_in_flight,
            } => Ok(FramePoll::WaitForPresent {
                in_flight,
                max_frames_in_flight,
            }),
            FrameStartDecision::Start(plan) => {
                self.slot_reserved = true;
                Ok(FramePoll::Start(plan))
            }
        }
    }

    /// Acquire the next swapchain image after waiting for the pending plan's
    /// `plan.wait`. Must be called after `plan_frame` returned `Start`.
    pub fn acquire_frame(&mut self, device: &Device) -> Result<AcquireOutcome, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        if self.prepared.is_some() {
            return Err(PresenterError::FramePrepared);
        }
        if !self.slot_reserved {
            if self.needs_recreate {
                return Err(PresenterError::NeedsRecreate);
            }
            return Err(PresenterError::NoFramePlan);
        }
        if self.needs_recreate {
            self.slot_reserved = false;
            self.pacer.on_frame_abandoned();
            return Err(PresenterError::NeedsRecreate);
        }
        // Reusing a swapchain image requires its previous GPU work to have
        // completed. The null backend does not block in acquire, so the
        // presenter enforces the completion contract before acquisition.
        if let Err(error) = self.wait_completion_for_image(device, self.next_image_index) {
            self.slot_reserved = false;
            self.pacer.on_frame_abandoned();
            return Err(error);
        }
        match device.acquire_next_image(self.swapchain) {
            Ok(AcquireResult::OutOfDate) => {
                self.slot_reserved = false;
                self.pacer.on_frame_abandoned();
                self.needs_recreate = true;
                Ok(AcquireOutcome::OutOfDate)
            }
            Ok(AcquireResult::Acquired {
                image_index,
                texture,
                suboptimal,
            }) => {
                let frame = AcquiredFrame {
                    image_index,
                    texture,
                    suboptimal,
                };
                self.slot_reserved = false;
                self.next_image_index = (image_index + 1) % self.info.image_count.max(1);
                self.prepared = Some(frame);
                Ok(AcquireOutcome::Acquired(frame))
            }
            Err(error) => {
                self.slot_reserved = false;
                self.pacer.on_frame_abandoned();
                Err(error.into())
            }
        }
    }

    /// Abandon a prepared or reserved frame without presenting it, releasing
    /// its acquired swapchain image and pacing slot. Used when recording or
    /// submission fails after acquisition.
    pub fn abandon_frame(&mut self, device: &Device) -> Result<(), PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let had_prepared = self.prepared.take().is_some();
        let had_reservation = self.slot_reserved;
        self.slot_reserved = false;
        if had_prepared {
            let result = device.abandon_swapchain_image(self.swapchain);
            self.pacer.on_frame_abandoned();
            // An acquired image cannot be handed back directly on every
            // backend; force callers to recreate the swapchain before reuse.
            self.needs_recreate = true;
            result?;
        } else if had_reservation {
            self.pacer.on_frame_abandoned();
        }
        Ok(())
    }

    /// Present the currently prepared frame and release its pacing slot.
    pub fn present_frame(&mut self, device: &Device) -> Result<PresentResult, PresenterError> {
        self.present_internal(device, None)
    }

    /// Present the currently prepared frame and track the GPU completion fence
    /// that will signal when rendering into the swapchain image has finished.
    /// Recreation, resize, and shutdown wait for tracked completions first.
    pub fn present_frame_with_fence(
        &mut self,
        device: &Device,
        fence: FenceHandle,
        value: u64,
    ) -> Result<PresentResult, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        if self.prepared.is_none() {
            return Err(PresenterError::NoPreparedFrame);
        }
        if value == 0 {
            return Err(PresenterError::InvalidFenceValue { value });
        }
        // Validate the handle upfront so a bad fence cannot leave a presented
        // frame with an untrackable completion record.
        device.fence_value(fence)?;
        self.present_internal(device, Some((fence, value)))
    }

    fn present_internal(
        &mut self,
        device: &Device,
        completion: Option<(FenceHandle, u64)>,
    ) -> Result<PresentResult, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let frame = self
            .prepared
            .take()
            .ok_or(PresenterError::NoPreparedFrame)?;
        match device.present(self.queue, self.swapchain, frame.image_index) {
            Ok(PresentResult::Presented) => {
                self.pacer.on_frame_presented();
                self.track_completion(frame.image_index, completion);
                Ok(PresentResult::Presented)
            }
            Ok(PresentResult::Suboptimal) => {
                self.pacer.on_frame_presented();
                self.track_completion(frame.image_index, completion);
                Ok(PresentResult::Suboptimal)
            }
            Ok(PresentResult::OutOfDate) => {
                self.pacer.on_frame_presented();
                self.track_completion(frame.image_index, completion);
                self.needs_recreate = true;
                Ok(PresentResult::OutOfDate)
            }
            Err(error) => {
                self.pacer.on_frame_abandoned();
                // The image was acquired but presentation failed. Vulkan has
                // no explicit release for acquired images; drop the backend
                // synchronization state and require a swapchain rebuild.
                let _ = device.abandon_swapchain_image(self.swapchain);
                self.needs_recreate = true;
                Err(error.into())
            }
        }
    }

    fn wait_completion_for_image(
        &mut self,
        device: &Device,
        image_index: u32,
    ) -> Result<(), PresenterError> {
        let Some(position) = self
            .pending_completions
            .iter()
            .position(|pending| pending.image_index == image_index)
        else {
            return Ok(());
        };
        let pending = self.pending_completions[position];
        match device.wait_fence(pending.fence, pending.value) {
            // Keep the record until the frame loop's completion poll drains it;
            // removing it here would hide the completion from that poll while
            // the frame's commands are still pending.
            Ok(()) => Ok(()),
            Err(RhiError::FenceNotSignaled {
                requested,
                completed,
            }) => Err(PresenterError::FrameStillInFlight {
                image_index: pending.image_index,
                fence: pending.fence,
                requested,
                completed,
            }),
            Err(error) => Err(error.into()),
        }
    }

    fn track_completion(&mut self, image_index: u32, completion: Option<(FenceHandle, u64)>) {
        if let Some((fence, value)) = completion {
            self.pending_completions.push(PendingFrameCompletion {
                image_index,
                fence,
                value,
            });
        }
    }

    /// Wait for all tracked GPU frame completions in presentation order and
    /// clear completed records. Returns the number of drained completions.
    pub fn wait_frame_completions(&mut self, device: &Device) -> Result<usize, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let mut drained = 0;
        let mut index = 0;
        while index < self.pending_completions.len() {
            let pending = self.pending_completions[index];
            match device.wait_fence(pending.fence, pending.value) {
                Ok(()) => {
                    drained += 1;
                    index += 1;
                }
                Err(RhiError::FenceNotSignaled {
                    requested,
                    completed,
                }) => {
                    self.pending_completions.drain(..index);
                    return Err(PresenterError::FrameStillInFlight {
                        image_index: pending.image_index,
                        fence: pending.fence,
                        requested,
                        completed,
                    });
                }
                Err(error) => {
                    self.pending_completions.drain(..index);
                    return Err(error.into());
                }
            }
        }
        self.pending_completions.clear();
        Ok(drained)
    }

    /// Poll tracked GPU frame completions without blocking and remove the
    /// completed prefix in presentation order. Returns how many completion
    /// records were released.
    pub fn poll_frame_completions(&mut self, device: &Device) -> Result<usize, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let mut drained = 0;
        while let Some(pending) = self.pending_completions.first().copied() {
            if device.fence_value(pending.fence)? < pending.value {
                break;
            }
            self.pending_completions.remove(0);
            drained += 1;
        }
        Ok(drained)
    }

    /// Recreate the swapchain using the current surface extent and request.
    pub fn recreate(&mut self, device: &Device) -> Result<SwapchainInfo, PresenterError> {
        let desc = self.swapchain_desc.clone();
        self.recreate_with_desc(device, desc)
    }

    /// Recreate the swapchain with a new description on the same surface, for
    /// example after an HDR color-space, format, or present-mode change.
    /// The stored description is updated only when recreation succeeds.
    pub fn recreate_with_desc(
        &mut self,
        device: &Device,
        desc: SwapchainDesc,
    ) -> Result<SwapchainInfo, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        if self.prepared.is_some() || self.slot_reserved {
            return Err(PresenterError::FrameInProgress);
        }
        if desc.surface != self.surface {
            return Err(PresenterError::SwapchainSurfaceMismatch {
                expected: self.surface,
                actual: desc.surface,
            });
        }
        self.wait_frame_completions(device)?;
        let info = device.recreate_swapchain(self.swapchain, desc.clone())?;
        self.swapchain_desc = desc;
        self.info = info;
        self.next_image_index = 0;
        self.needs_recreate = false;
        self.pacer.reset();
        Ok(info)
    }

    /// Resize the surface and recreate its swapchain.
    pub fn resize(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
    ) -> Result<SwapchainInfo, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        if self.prepared.is_some() || self.slot_reserved {
            return Err(PresenterError::FrameInProgress);
        }
        self.wait_frame_completions(device)?;
        device.resize_surface(self.surface, width, height)?;
        self.needs_recreate = true;
        self.recreate(device)
    }

    /// Mark the presentation target as needing recreation (for example after
    /// an external surface invalidation or HDR mode change).
    pub fn mark_needs_recreate(&mut self) {
        if !self.shutdown {
            self.needs_recreate = true;
        }
    }

    /// Destroy the swapchain and surface owned by this presenter. Idempotent.
    pub fn shutdown(&mut self, device: &Device) -> Result<(), PresenterError> {
        if self.shutdown {
            return Ok(());
        }
        if self.prepared.is_some() || self.slot_reserved {
            return Err(PresenterError::FrameInProgress);
        }
        self.wait_frame_completions(device)?;
        device.destroy_swapchain(self.swapchain)?;
        device.destroy_surface(self.surface)?;
        self.shutdown = true;
        self.next_image_index = 0;
        self.needs_recreate = false;
        self.pacer.reset();
        Ok(())
    }

    /// Feed GPU/CPU frame times into the optional dynamic resolution controller.
    pub fn observe_frame_times(
        &mut self,
        gpu_frame_time: Duration,
        cpu_frame_time: Duration,
    ) -> Result<Option<ResolutionDecision>, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let target = self.dynamic_resolution_target();
        let Some(controller) = self.resolution.as_mut() else {
            return Ok(None);
        };
        Ok(Some(controller.update(
            gpu_frame_time,
            cpu_frame_time,
            target,
        )?))
    }

    /// Feed the measured wall-clock frame interval as a GPU-time proxy.
    ///
    /// Used when the device cannot publish timestamp queries: the interval
    /// still contains GPU work plus driver blocking, so a stretched interval
    /// means the GPU cannot keep up. Pacing waits are part of the interval,
    /// which keeps a frame-rate cap at a ratio of 1.0 instead of reporting a
    /// GPU or CPU bound frame.
    pub fn observe_frame_interval(
        &mut self,
        frame_interval: Duration,
        cpu_frame_time: Duration,
    ) -> Result<Option<ResolutionDecision>, PresenterError> {
        if self.shutdown {
            return Err(PresenterError::Shutdown);
        }
        let target = self.dynamic_resolution_target();
        let Some(controller) = self.resolution.as_mut() else {
            return Ok(None);
        };
        Ok(Some(controller.update(
            frame_interval,
            cpu_frame_time,
            target,
        )?))
    }

    /// Target frame time the dynamic resolution controller scales against.
    fn dynamic_resolution_target(&self) -> Duration {
        let interval = self.pacer.effective_interval();
        if interval.is_zero() {
            self.pacer.config().refresh_interval
        } else {
            interval
        }
    }
}
