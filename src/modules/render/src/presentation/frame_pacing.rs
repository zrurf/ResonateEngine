//! Deterministic frame pacing state machine driven by caller-supplied
//! monotonic timestamps and display refresh feedback.

use std::time::Duration;

use thiserror::Error;

/// Semantic presentation pacing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacingMode {
    /// Strict vertical sync: frame starts align to refresh boundaries.
    Vsync,
    /// Vertical sync with late frames starting immediately instead of waiting.
    VsyncRelaxed,
    /// Tear-free mailbox presentation; paced only by an optional frame-rate cap.
    Mailbox,
    /// Immediate presentation; paced only by an optional frame-rate cap.
    Immediate,
}

/// Configuration for [`FramePacer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FramePacerConfig {
    pub mode: PacingMode,
    /// Estimated display refresh interval; must be greater than zero.
    pub refresh_interval: Duration,
    /// Optional frame-rate cap in frames per second, in `[1, 1000]`.
    pub target_frame_rate: Option<f32>,
    /// Maximum simultaneously in-flight frames; must be at least 1.
    pub max_frames_in_flight: u32,
}

impl Default for FramePacerConfig {
    fn default() -> Self {
        Self {
            mode: PacingMode::Vsync,
            refresh_interval: Duration::from_micros(16_667),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        }
    }
}

/// Invalid pacing configuration.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum FramePacingError {
    #[error("invalid frame pacing config: {0}")]
    InvalidConfig(String),
    #[error("refresh interval must be in (0, 10s], got {0:?}")]
    InvalidRefreshInterval(Duration),
    #[error("target frame rate must be finite and in [1, 1000] fps, got {0}")]
    InvalidTargetFrameRate(f32),
    #[error("max_frames_in_flight must be at least 1")]
    InvalidMaxFramesInFlight,
}

/// Pacing plan for a frame that may start now or after `wait`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePlan {
    /// Duration the caller should wait before starting the frame.
    pub wait: Duration,
    /// Planned frame start timestamp (monotonic domain supplied by caller).
    pub scheduled_at: Duration,
    /// Number of missed vsync boundaries or pacing deadlines while catching up.
    pub missed_periods: u32,
    /// How late the previous schedule was when this decision was taken.
    pub late_by: Duration,
    /// In-flight count including this newly reserved frame.
    pub in_flight: u32,
    pub max_frames_in_flight: u32,
}

/// Result of asking the pacer whether a new frame may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStartDecision {
    /// Frame slot is available; wait `plan.wait` and start the frame.
    Start(FramePlan),
    /// All frame slots are in flight; wait for a present completion.
    WaitForPresent {
        in_flight: u32,
        max_frames_in_flight: u32,
    },
}

/// Deterministic frame pacing controller.
#[derive(Debug, Clone)]
pub struct FramePacer {
    config: FramePacerConfig,
    last_target: Option<Duration>,
    in_flight: u32,
}

impl FramePacer {
    pub fn new(config: FramePacerConfig) -> Result<Self, FramePacingError> {
        validate_config(config)?;
        Ok(Self {
            config,
            last_target: None,
            in_flight: 0,
        })
    }

    pub fn config(&self) -> FramePacerConfig {
        self.config
    }

    pub fn in_flight(&self) -> u32 {
        self.in_flight
    }

    /// Change the estimated display refresh interval and clear schedule state.
    pub fn set_refresh_interval(&mut self, interval: Duration) -> Result<(), FramePacingError> {
        validate_refresh_interval(interval)?;
        self.config.refresh_interval = interval;
        self.last_target = None;
        Ok(())
    }

    /// Change the frame-rate cap and clear schedule state.
    pub fn set_target_frame_rate(
        &mut self,
        frame_rate: Option<f32>,
    ) -> Result<(), FramePacingError> {
        validate_target_frame_rate(frame_rate)?;
        self.config.target_frame_rate = frame_rate;
        self.last_target = None;
        Ok(())
    }

    /// Change the in-flight cap; existing in-flight frames are preserved.
    pub fn set_max_frames_in_flight(&mut self, max_frames: u32) -> Result<(), FramePacingError> {
        if max_frames == 0 {
            return Err(FramePacingError::InvalidMaxFramesInFlight);
        }
        self.config.max_frames_in_flight = max_frames;
        Ok(())
    }

    /// Effective pacing interval implied by mode, refresh interval, and fps cap.
    pub fn effective_interval(&self) -> Duration {
        effective_interval(&self.config)
    }

    /// Reset schedule history and in-flight count.
    pub fn reset(&mut self) {
        self.last_target = None;
        self.in_flight = 0;
    }

    /// Record that a previously started frame was presented or released.
    pub fn on_frame_presented(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    /// Record that a reserved frame failed before present (acquire failure, etc.).
    pub fn on_frame_abandoned(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    /// Ask to start the next frame at monotonic time `now`.
    pub fn begin_frame(&mut self, now: Duration) -> FrameStartDecision {
        if self.in_flight >= self.config.max_frames_in_flight {
            return FrameStartDecision::WaitForPresent {
                in_flight: self.in_flight,
                max_frames_in_flight: self.config.max_frames_in_flight,
            };
        }
        let interval = self.effective_interval();
        let scheduled = match self.last_target {
            Some(last) => last.checked_add(interval).unwrap_or(now),
            None => now,
        };
        let mut target = scheduled;
        let mut missed_periods = 0u32;
        let mut wait = Duration::ZERO;
        let scheduled_at;
        let mut late_by = Duration::ZERO;
        let vsync_mode = matches!(
            self.config.mode,
            PacingMode::Vsync | PacingMode::VsyncRelaxed
        );
        if vsync_mode {
            if target < now {
                late_by = now.saturating_sub(target);
                while target < now {
                    missed_periods = missed_periods.saturating_add(1);
                    target = target.checked_add(interval).unwrap_or(now);
                    if interval.is_zero() {
                        break;
                    }
                }
            }
            if self.config.mode == PacingMode::VsyncRelaxed && missed_periods > 0 {
                wait = Duration::ZERO;
                scheduled_at = now;
                // The late frame starts immediately for the boundary at `target`;
                // the next frame schedules against that boundary rather than one more interval later.
                self.last_target = Some(target.saturating_sub(interval));
            } else {
                wait = target.saturating_sub(now);
                scheduled_at = target;
                self.last_target = Some(target);
            }
        } else if interval.is_zero() {
            scheduled_at = now;
            self.last_target = Some(now);
        } else if target < now {
            late_by = now.saturating_sub(target);
            missed_periods = 1;
            scheduled_at = now;
            self.last_target = Some(now);
        } else {
            wait = target.saturating_sub(now);
            scheduled_at = target;
            self.last_target = Some(target);
        }
        self.in_flight = self.in_flight.saturating_add(1);
        FrameStartDecision::Start(FramePlan {
            wait,
            scheduled_at,
            missed_periods,
            late_by,
            in_flight: self.in_flight,
            max_frames_in_flight: self.config.max_frames_in_flight,
        })
    }
}

fn effective_interval(config: &FramePacerConfig) -> Duration {
    let refresh = config.refresh_interval;
    let vsync_mode = matches!(config.mode, PacingMode::Vsync | PacingMode::VsyncRelaxed);
    match config.target_frame_rate {
        Some(frame_rate) => {
            let cap_seconds = 1.0 / f64::from(frame_rate);
            if vsync_mode {
                let refresh_seconds = refresh.as_secs_f64();
                let multiple = (cap_seconds / refresh_seconds).ceil().max(1.0);
                let total_seconds = refresh_seconds * multiple;
                Duration::from_secs_f64(total_seconds)
            } else {
                Duration::from_secs_f64(cap_seconds)
            }
        }
        None if vsync_mode => refresh,
        None => Duration::ZERO,
    }
}

fn validate_config(config: FramePacerConfig) -> Result<(), FramePacingError> {
    validate_refresh_interval(config.refresh_interval)?;
    validate_target_frame_rate(config.target_frame_rate)?;
    if config.max_frames_in_flight == 0 {
        return Err(FramePacingError::InvalidMaxFramesInFlight);
    }
    Ok(())
}

fn validate_refresh_interval(interval: Duration) -> Result<(), FramePacingError> {
    if interval.is_zero() || interval > Duration::from_secs(10) {
        return Err(FramePacingError::InvalidRefreshInterval(interval));
    }
    Ok(())
}

fn validate_target_frame_rate(frame_rate: Option<f32>) -> Result<(), FramePacingError> {
    if let Some(value) = frame_rate
        && (!value.is_finite() || !(1.0..=1000.0).contains(&value))
    {
        return Err(FramePacingError::InvalidTargetFrameRate(value));
    }
    Ok(())
}
