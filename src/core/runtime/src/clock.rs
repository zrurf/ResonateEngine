//! World clock, fixed-step accumulation, pause/time-scale, and frame contexts

use std::time::Duration;

use thiserror::Error;

const DEFAULT_MAX_DELTA_MS: u64 = 250;
const DEFAULT_MAX_TICKS_PER_FRAME: u32 = 8;

/// Errors from clock configuration or time-scale updates.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ClockError {
    #[error("fixed timestep must be non-zero")]
    ZeroFixedStep,
    #[error("max ticks per frame must be non-zero")]
    ZeroMaxTicks,
    #[error("max frame delta must be non-zero")]
    ZeroMaxDelta,
    #[error("time scale must be finite and positive")]
    InvalidTimeScale,
}

/// Immutable context for one fixed simulation step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickContext {
    pub tick_id: u64,
    pub dt: Duration,
    /// Simulation time after this step completes.
    pub world_time: Duration,
}

/// Immutable per-frame context passed to frame-level consumers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameContext {
    pub frame_number: u64,
    pub presentation_delta: Duration,
    pub real_delta: Duration,
    pub alpha: f32,
    pub reset: bool,
}

/// Per-world virtual clock driving fixed-step simulation.
#[derive(Debug, Clone)]
pub struct WorldClock {
    fixed_dt: Duration,
    accumulator: Duration,
    next_tick_id: u64,
    world_time: Duration,
    paused: bool,
    time_scale: f64,
    max_delta: Duration,
    max_ticks_per_frame: u32,
    discarded_time: Duration,
}

impl WorldClock {
    pub fn new(fixed_dt: Duration) -> Result<Self, ClockError> {
        if fixed_dt.is_zero() {
            return Err(ClockError::ZeroFixedStep);
        }
        Ok(Self {
            fixed_dt,
            accumulator: Duration::ZERO,
            next_tick_id: 0,
            world_time: Duration::ZERO,
            paused: false,
            time_scale: 1.0,
            max_delta: Duration::from_millis(DEFAULT_MAX_DELTA_MS),
            max_ticks_per_frame: DEFAULT_MAX_TICKS_PER_FRAME,
            discarded_time: Duration::ZERO,
        })
    }

    /// Override frame delta clamp and per-frame fixed-step cap.
    pub fn with_limits(
        mut self,
        max_delta: Duration,
        max_ticks_per_frame: u32,
    ) -> Result<Self, ClockError> {
        if max_delta.is_zero() {
            return Err(ClockError::ZeroMaxDelta);
        }
        if max_ticks_per_frame == 0 {
            return Err(ClockError::ZeroMaxTicks);
        }
        self.max_delta = max_delta;
        self.max_ticks_per_frame = max_ticks_per_frame;
        Ok(self)
    }

    pub fn fixed_dt(&self) -> Duration {
        self.fixed_dt
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn time_scale(&self) -> f64 {
        self.time_scale
    }

    pub fn set_time_scale(&mut self, scale: f64) -> Result<(), ClockError> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(ClockError::InvalidTimeScale);
        }
        self.time_scale = scale;
        Ok(())
    }

    /// Next tick id that will be assigned.
    pub fn completed_ticks(&self) -> u64 {
        self.next_tick_id
    }

    /// Simulation time of the last completed step.
    pub fn world_time(&self) -> Duration {
        self.world_time
    }

    /// Fraction of the next fixed step already accumulated, in `[0, 1)`.
    pub fn alpha(&self) -> f32 {
        let alpha = self.accumulator.as_secs_f64() / self.fixed_dt.as_secs_f64();
        (alpha as f32).clamp(0.0, 1.0)
    }

    pub fn discarded_time(&self) -> Duration {
        self.discarded_time
    }

    /// Advance the clock by one presentation frame and return due fixed steps.
    pub fn advance(&mut self, frame_delta: Duration) -> Vec<TickContext> {
        if self.paused {
            return Vec::new();
        }
        let clamped = frame_delta.min(self.max_delta);
        let scaled_nanos = (clamped.as_nanos() as f64 * self.time_scale)
            .round()
            .clamp(0.0, u64::MAX as f64) as u64;
        let scaled = Duration::from_nanos(scaled_nanos);
        self.accumulator = self.accumulator.saturating_add(scaled);

        let mut ticks = Vec::new();
        for _ in 0..self.max_ticks_per_frame {
            if self.accumulator < self.fixed_dt {
                break;
            }
            self.accumulator -= self.fixed_dt;
            let tick_id = self.next_tick_id;
            self.next_tick_id = self.next_tick_id.saturating_add(1);
            self.world_time = self.world_time.saturating_add(self.fixed_dt);
            ticks.push(TickContext {
                tick_id,
                dt: self.fixed_dt,
                world_time: self.world_time,
            });
        }

        if self.accumulator >= self.fixed_dt {
            let fixed_nanos = self.fixed_dt.as_nanos();
            let excess_steps = self
                .accumulator
                .as_nanos()
                .checked_div(fixed_nanos)
                .unwrap_or(0);
            let excess_nanos = excess_steps
                .saturating_mul(fixed_nanos)
                .min(u64::MAX as u128) as u64;
            let excess = Duration::from_nanos(excess_nanos);
            self.discarded_time = self.discarded_time.saturating_add(excess);
            self.accumulator = self.accumulator.saturating_sub(excess);
        }
        ticks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_fixed_steps_and_alpha() {
        let mut clock = WorldClock::new(Duration::from_millis(100)).unwrap();
        assert!(clock.advance(Duration::from_millis(50)).is_empty());
        assert!((clock.alpha() - 0.5).abs() < 1e-6);
        let ticks = clock.advance(Duration::from_millis(180));
        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[0].tick_id, 0);
        assert_eq!(ticks[1].tick_id, 1);
        assert_eq!(ticks[1].world_time, Duration::from_millis(200));
        assert!((clock.alpha() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn caps_ticks_and_discards_excess_time() {
        let mut clock = WorldClock::new(Duration::from_millis(100))
            .unwrap()
            .with_limits(Duration::from_millis(1000), 2)
            .unwrap();
        let ticks = clock.advance(Duration::from_millis(550));
        assert_eq!(ticks.len(), 2);
        assert_eq!(clock.completed_ticks(), 2);
        assert_eq!(clock.discarded_time(), Duration::from_millis(300));
        assert!((clock.alpha() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn pause_freezes_accumulation_and_rejects_bad_scale() {
        let mut clock = WorldClock::new(Duration::from_millis(100)).unwrap();
        clock.advance(Duration::from_millis(40));
        let alpha = clock.alpha();
        clock.set_paused(true);
        assert!(clock.advance(Duration::from_millis(500)).is_empty());
        assert_eq!(clock.alpha(), alpha);
        clock.set_paused(false);
        assert!(clock.set_time_scale(0.0).is_err());
        assert!(clock.set_time_scale(f64::NAN).is_err());
        clock.set_time_scale(2.0).unwrap();
        let ticks = clock.advance(Duration::from_millis(50));
        assert_eq!(ticks.len(), 1);
    }

    #[test]
    fn clamps_large_deltas() {
        let mut clock = WorldClock::new(Duration::from_millis(100))
            .unwrap()
            .with_limits(Duration::from_millis(150), 8)
            .unwrap();
        let ticks = clock.advance(Duration::from_secs(10));
        assert_eq!(ticks.len(), 1);
        assert_eq!(clock.discarded_time(), Duration::ZERO);
    }
}
