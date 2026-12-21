//! Task runtime configuration

/// Configuration for a [`crate::TaskRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRuntimeConfig {
    /// Number of worker threads; zero runs tasks only through assisted waits.
    pub worker_count: usize,
    /// Stack size for each worker thread in bytes.
    pub stack_size: usize,
    /// Maximum number of concurrently running `Latent` tasks.
    pub latent_quota: usize,
    /// Spin iterations before an idle worker blocks.
    pub spin_loops: u32,
    /// Thread name prefix for workers.
    pub worker_name_prefix: &'static str,
}

impl TaskRuntimeConfig {
    /// Default configuration sized for the current machine.
    pub fn for_available_parallelism(available: usize) -> Self {
        let worker_count = available.saturating_sub(2).max(1);
        let latent_quota = worker_count.saturating_sub(1).max(1);
        Self {
            worker_count,
            stack_size: 2 * 1024 * 1024,
            latent_quota,
            spin_loops: 128,
            worker_name_prefix: "resonate-task",
        }
    }

    /// Set the worker count; the latent quota shrinks to fit when needed.
    pub const fn with_worker_count(mut self, worker_count: usize, latent_quota: usize) -> Self {
        self.worker_count = worker_count;
        self.latent_quota = latent_quota;
        self
    }
}

impl Default for TaskRuntimeConfig {
    fn default() -> Self {
        let available = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(4);
        Self::for_available_parallelism(available)
    }
}
