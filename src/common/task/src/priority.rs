//! Task priorities and priority sets

/// Task priority levels ordered from highest to lowest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Priority {
    /// Background work with a concurrency quota.
    Latent = 0,
    /// Default frame work such as ECS systems.
    Normal = 1,
    /// Render-path work and parallel command recording.
    RenderPath = 2,
    /// Very short critical-path work for startup and shutdown.
    Critical = 3,
}

impl Priority {
    /// Priorities ordered from highest to lowest.
    pub const HIGH_TO_LOW: [Self; 4] =
        [Self::Critical, Self::RenderPath, Self::Normal, Self::Latent];

    /// Queue lane index, 0 for the highest priority.
    #[inline]
    pub const fn slot(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::RenderPath => 1,
            Self::Normal => 2,
            Self::Latent => 3,
        }
    }

    /// Human-readable name for diagnostics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::RenderPath => "render-path",
            Self::Normal => "normal",
            Self::Latent => "latent",
        }
    }
}

/// Set of priorities used to filter assisted task execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrioritySet(u8);

impl PrioritySet {
    /// Empty set.
    pub const NONE: Self = Self(0);
    /// All priorities.
    pub const ALL: Self = Self(0b1111);
    /// Frame work: `Normal` and `RenderPath`.
    pub const FRAME: Self =
        Self((1 << Priority::Normal.slot()) | (1 << Priority::RenderPath.slot()));

    /// Return a new set with `priority` included.
    #[inline]
    pub const fn with(self, priority: Priority) -> Self {
        Self(self.0 | (1 << priority.slot()))
    }

    /// Whether `priority` is in the set.
    #[inline]
    pub const fn contains(self, priority: Priority) -> bool {
        (self.0 & (1 << priority.slot())) != 0
    }
}
