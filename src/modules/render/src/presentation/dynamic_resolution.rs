//! Dynamic resolution controller with quantile smoothing, hysteresis, CPU-bound
//! detection, asymmetric response, and upscale cooldown.

use std::collections::VecDeque;
use std::time::Duration;

use thiserror::Error;

/// Configuration for [`DynamicResolutionController`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicResolutionConfig {
    /// Lowest allowed internal render scale.
    pub min_scale: f32,
    /// Highest allowed internal render scale.
    pub max_scale: f32,
    /// Fractional scale reduction per downscale step.
    pub step_down: f32,
    /// Fractional scale increase per upscale step.
    pub step_up: f32,
    /// GPU frame-time ratio at or above which downscaling is considered.
    pub down_threshold: f32,
    /// GPU frame-time ratio at or below which upscaling is considered.
    pub up_threshold: f32,
    /// Number of recent frames used for downscale quantile decisions.
    pub down_window_frames: usize,
    /// Number of recent frames required for upscale decisions.
    pub up_window_frames: usize,
    /// Quantile in `[0, 1]` used to ignore isolated spikes.
    pub percentile: f32,
    /// Frames to wait after a scale change before allowing another upscale.
    pub up_cooldown_frames: u32,
}

impl Default for DynamicResolutionConfig {
    fn default() -> Self {
        Self {
            min_scale: 0.25,
            max_scale: 1.0,
            step_down: 0.1,
            step_up: 0.05,
            down_threshold: 1.08,
            up_threshold: 0.85,
            down_window_frames: 5,
            up_window_frames: 30,
            percentile: 0.9,
            up_cooldown_frames: 60,
        }
    }
}

/// Invalid controller configuration or input.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum DynamicResolutionError {
    #[error("invalid dynamic resolution config: {0}")]
    InvalidConfig(String),
    #[error("scale {scale} is outside [{min}, {max}] or not finite")]
    InvalidScale { scale: f32, min: f32, max: f32 },
    #[error("target frame time must be greater than zero")]
    InvalidTargetFrameTime,
}

/// Outcome reason returned with each [`ResolutionDecision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionReason {
    ScaleDown,
    ScaleUp,
    InsufficientSamples,
    CpuBound,
    Cooldown,
    WithinThreshold,
    AtMinScale,
    AtMaxScale,
}

/// Result of observing one frame of timing feedback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolutionDecision {
    pub previous_scale: f32,
    pub scale: f32,
    pub reason: ResolutionReason,
    /// Quantile of recent GPU frame time divided by target frame time.
    pub gpu_ratio: f32,
    /// Quantile of recent CPU frame time divided by target frame time.
    pub cpu_ratio: f32,
}

impl ResolutionDecision {
    /// Whether the controller changed the render scale for this frame.
    pub fn changed(&self) -> bool {
        self.previous_scale != self.scale
    }
}

/// Deterministic dynamic resolution controller.
#[derive(Debug, Clone)]
pub struct DynamicResolutionController {
    config: DynamicResolutionConfig,
    scale: f32,
    gpu_samples: VecDeque<f32>,
    cpu_samples: VecDeque<f32>,
    frames_since_change: u32,
}

impl DynamicResolutionController {
    /// Create a controller starting at `max_scale`.
    pub fn new(config: DynamicResolutionConfig) -> Result<Self, DynamicResolutionError> {
        let max_scale = config.max_scale;
        Self::with_initial_scale(config, max_scale)
    }

    /// Create a controller starting at an explicit scale.
    pub fn with_initial_scale(
        config: DynamicResolutionConfig,
        initial_scale: f32,
    ) -> Result<Self, DynamicResolutionError> {
        validate_config(config)?;
        validate_scale(initial_scale, &config)?;
        Ok(Self {
            config,
            scale: initial_scale,
            gpu_samples: VecDeque::new(),
            cpu_samples: VecDeque::new(),
            frames_since_change: 0,
        })
    }

    pub fn config(&self) -> DynamicResolutionConfig {
        self.config
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn sample_count(&self) -> usize {
        self.gpu_samples.len()
    }

    /// Reset current scale and clear timing history and cooldown state.
    pub fn reset(&mut self, scale: f32) -> Result<(), DynamicResolutionError> {
        validate_scale(scale, &self.config)?;
        self.scale = scale;
        self.gpu_samples.clear();
        self.cpu_samples.clear();
        self.frames_since_change = 0;
        Ok(())
    }

    /// Observe one frame's GPU/CPU timings against the target frame time.
    pub fn update(
        &mut self,
        gpu_frame_time: Duration,
        cpu_frame_time: Duration,
        target_frame_time: Duration,
    ) -> Result<ResolutionDecision, DynamicResolutionError> {
        let target_seconds = target_frame_time.as_secs_f64();
        if target_seconds <= 0.0 || !target_seconds.is_finite() {
            return Err(DynamicResolutionError::InvalidTargetFrameTime);
        }
        let gpu_ratio = (gpu_frame_time.as_secs_f64() / target_seconds) as f32;
        let cpu_ratio = (cpu_frame_time.as_secs_f64() / target_seconds) as f32;
        let window = self
            .config
            .down_window_frames
            .max(self.config.up_window_frames);
        push_sample(&mut self.gpu_samples, gpu_ratio, window);
        push_sample(&mut self.cpu_samples, cpu_ratio, window);
        self.frames_since_change = self.frames_since_change.saturating_add(1);

        let previous_scale = self.scale;
        if self.gpu_samples.len() < self.config.down_window_frames {
            return Ok(self.decision(
                previous_scale,
                ResolutionReason::InsufficientSamples,
                gpu_ratio,
                cpu_ratio,
            ));
        }

        let gpu_down = quantile(
            &self.gpu_samples,
            self.config.down_window_frames,
            self.config.percentile,
        );
        let cpu_down = quantile(
            &self.cpu_samples,
            self.config.down_window_frames,
            self.config.percentile,
        );
        if cpu_down >= self.config.down_threshold && cpu_down >= gpu_down {
            return Ok(self.decision(
                previous_scale,
                ResolutionReason::CpuBound,
                gpu_down,
                cpu_down,
            ));
        }

        if gpu_down >= self.config.down_threshold {
            if self.scale <= self.config.min_scale {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::AtMinScale,
                    gpu_down,
                    cpu_down,
                ));
            }
            self.scale = (self.scale * (1.0 - self.config.step_down))
                .max(self.config.min_scale)
                .min(self.config.max_scale);
            self.frames_since_change = 0;
            return Ok(self.decision(
                previous_scale,
                ResolutionReason::ScaleDown,
                gpu_down,
                cpu_down,
            ));
        }

        if gpu_down <= self.config.up_threshold {
            if self.scale >= self.config.max_scale {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::AtMaxScale,
                    gpu_down,
                    cpu_down,
                ));
            }
            if self.gpu_samples.len() < self.config.up_window_frames {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::InsufficientSamples,
                    gpu_down,
                    cpu_down,
                ));
            }
            let gpu_up = quantile(
                &self.gpu_samples,
                self.config.up_window_frames,
                self.config.percentile,
            );
            let cpu_up = quantile(
                &self.cpu_samples,
                self.config.up_window_frames,
                self.config.percentile,
            );
            if cpu_up >= self.config.down_threshold && cpu_up >= gpu_up {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::CpuBound,
                    gpu_up,
                    cpu_up,
                ));
            }
            if gpu_up > self.config.up_threshold {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::WithinThreshold,
                    gpu_up,
                    cpu_up,
                ));
            }
            if self.frames_since_change < self.config.up_cooldown_frames {
                return Ok(self.decision(
                    previous_scale,
                    ResolutionReason::Cooldown,
                    gpu_up,
                    cpu_up,
                ));
            }
            self.scale = (self.scale * (1.0 + self.config.step_up))
                .max(self.config.min_scale)
                .min(self.config.max_scale);
            self.frames_since_change = 0;
            return Ok(self.decision(previous_scale, ResolutionReason::ScaleUp, gpu_up, cpu_up));
        }

        Ok(self.decision(
            previous_scale,
            ResolutionReason::WithinThreshold,
            gpu_down,
            cpu_down,
        ))
    }

    fn decision(
        &self,
        previous_scale: f32,
        reason: ResolutionReason,
        gpu_ratio: f32,
        cpu_ratio: f32,
    ) -> ResolutionDecision {
        ResolutionDecision {
            previous_scale,
            scale: self.scale,
            reason,
            gpu_ratio,
            cpu_ratio,
        }
    }
}

fn push_sample(samples: &mut VecDeque<f32>, value: f32, capacity: usize) {
    if samples.len() == capacity {
        samples.pop_front();
    }
    samples.push_back(value);
}

fn quantile(samples: &VecDeque<f32>, window: usize, percentile: f32) -> f32 {
    let count = samples.len().min(window);
    if count == 0 {
        return 0.0;
    }
    let start = samples.len() - count;
    let mut values: Vec<f32> = samples.iter().skip(start).copied().collect();
    values.sort_by(|left, right| left.total_cmp(right));
    let index = (((count - 1) as f32) * percentile).round() as usize;
    values[index.min(values.len() - 1)]
}

fn validate_config(config: DynamicResolutionConfig) -> Result<(), DynamicResolutionError> {
    let invalid = |message: String| Err(DynamicResolutionError::InvalidConfig(message));
    if !config.min_scale.is_finite()
        || !config.max_scale.is_finite()
        || config.min_scale <= 0.0
        || config.max_scale > 1.0
        || config.min_scale > config.max_scale
    {
        return invalid(format!(
            "scale range [{}, {}] must satisfy 0 < min <= max <= 1",
            config.min_scale, config.max_scale
        ));
    }
    if !config.step_down.is_finite() || config.step_down <= 0.0 || config.step_down > 1.0 {
        return invalid(format!("step_down {} must be in (0, 1]", config.step_down));
    }
    if !config.step_up.is_finite() || config.step_up <= 0.0 || config.step_up > 1.0 {
        return invalid(format!("step_up {} must be in (0, 1]", config.step_up));
    }
    if !config.down_threshold.is_finite()
        || !config.up_threshold.is_finite()
        || config.up_threshold <= 0.0
        || config.down_threshold <= config.up_threshold
    {
        return invalid(format!(
            "thresholds must satisfy 0 < up_threshold < down_threshold, got up={} down={}",
            config.up_threshold, config.down_threshold
        ));
    }
    if config.down_window_frames == 0 || config.up_window_frames == 0 {
        return invalid("window frame counts must be at least 1".to_string());
    }
    if !config.percentile.is_finite() || !(0.0..=1.0).contains(&config.percentile) {
        return invalid(format!(
            "percentile {} must be in [0, 1]",
            config.percentile
        ));
    }
    Ok(())
}

fn validate_scale(
    scale: f32,
    config: &DynamicResolutionConfig,
) -> Result<(), DynamicResolutionError> {
    if !scale.is_finite() || scale < config.min_scale || scale > config.max_scale {
        return Err(DynamicResolutionError::InvalidScale {
            scale,
            min: config.min_scale,
            max: config.max_scale,
        });
    }
    Ok(())
}
