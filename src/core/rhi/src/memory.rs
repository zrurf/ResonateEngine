//! Explicit memory allocations and the device memory-manager view.

use std::ops::{Deref, DerefMut};

use crate::device::{Device, validate_buffer_desc, validate_texture_desc};
use crate::error::RhiError;
use crate::handles::{AllocationHandle, BufferHandle, TextureHandle};
use crate::state::{AllocationResource, BufferResource, TextureResource};
use crate::sync::array_layer_count;
use crate::types::{BufferDesc, MemoryHeapBudget, MemoryKind, MemoryStatistics, TextureDesc};

/// Description of an explicit GPU memory allocation.
///
/// `alignment` is normalized to at least 1 and must be a power of two.
/// `memory` selects the semantic memory class; resources bound to this
/// allocation must request the same class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllocationDesc {
    pub size: u64,
    pub alignment: u64,
    pub memory: MemoryKind,
    pub dedicated: bool,
}

impl AllocationDesc {
    pub const fn new(size: u64, memory: MemoryKind) -> Self {
        Self {
            size,
            alignment: 1,
            memory,
            dedicated: false,
        }
    }

    pub const fn with_alignment(mut self, alignment: u64) -> Self {
        self.alignment = alignment;
        self
    }

    pub const fn with_dedicated(mut self, dedicated: bool) -> Self {
        self.dedicated = dedicated;
        self
    }
}

/// Metadata of a live explicit allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationInfo {
    pub size: u64,
    pub alignment: u64,
    pub memory: MemoryKind,
    pub dedicated: bool,
    pub mapped: bool,
}

/// A host mapping over a subrange of an explicit allocation.
///
/// The mapping is released when the guard is dropped. The allocation cannot
/// be destroyed, mapped a second time, or bound to a resource while a guard
/// is alive.
pub struct MappedAllocation<'a> {
    device: &'a Device,
    handle: AllocationHandle,
    offset: u64,
    len: usize,
    ptr: *mut u8,
}

impl std::fmt::Debug for MappedAllocation<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedAllocation")
            .field("handle", &self.handle)
            .field("offset", &self.offset)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl MappedAllocation<'_> {
    pub fn handle(&self) -> AllocationHandle {
        self.handle
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Flush `size` bytes at `offset` (relative to the mapped subrange).
    pub fn flush_range(&self, offset: u64, size: u64) -> Result<(), RhiError> {
        let (absolute_offset, size) = self.validate_subrange(offset, size, "flush")?;
        if let Some(backend) = &self.device.backend_device {
            backend.flush_allocation_range(self.handle, absolute_offset, size)?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), RhiError> {
        self.flush_range(0, self.len as u64)
    }

    /// Invalidate `size` bytes at `offset` (relative to the mapped subrange)
    /// so subsequent host reads observe device writes.
    pub fn invalidate_range(&self, offset: u64, size: u64) -> Result<(), RhiError> {
        let (absolute_offset, size) = self.validate_subrange(offset, size, "invalidate")?;
        if let Some(backend) = &self.device.backend_device {
            backend.invalidate_allocation_range(self.handle, absolute_offset, size)?;
        }
        Ok(())
    }

    pub fn invalidate(&self) -> Result<(), RhiError> {
        self.invalidate_range(0, self.len as u64)
    }

    fn validate_subrange(
        &self,
        offset: u64,
        size: u64,
        operation: &'static str,
    ) -> Result<(u64, u64), RhiError> {
        if size == 0 {
            return Err(RhiError::InvalidArgument(format!(
                "mapped allocation {operation} size must be greater than zero"
            )));
        }
        let end = offset.checked_add(size).ok_or_else(|| {
            RhiError::InvalidArgument(format!("mapped allocation {operation} range overflows"))
        })?;
        if end > self.len as u64 {
            return Err(RhiError::InvalidArgument(format!(
                "mapped allocation {operation} range [{offset}, {end}) exceeds mapped length {}",
                self.len
            )));
        }
        let absolute = self.offset.checked_add(offset).ok_or_else(|| {
            RhiError::InvalidArgument(format!("mapped allocation {operation} offset overflows"))
        })?;
        Ok((absolute, size))
    }
}

impl Deref for MappedAllocation<'_> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        // SAFETY: `ptr` was returned by the backend for this allocation and
        // remains mapped until the guard's Drop unmaps it.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl DerefMut for MappedAllocation<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: as in `deref`, with exclusive access guaranteed by `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for MappedAllocation<'_> {
    fn drop(&mut self) {
        let _ = self.device.unmap_allocation_inner(self.handle);
    }
}

/// Lightweight view exposing explicit allocation management and budget
/// queries for one device.
/// Defragmentation algorithm requested from a backend memory manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DefragmentationStrategy {
    /// Fast, low-move-count pass suitable for frequent frame-boundary calls.
    Fast,
    /// Balanced move count and compaction quality.
    #[default]
    Balanced,
    /// Maximum compaction at the cost of more moves.
    Full,
    /// Extensive compaction for allocators with non-trivial resource alignment.
    Extensive,
}

/// Limits and strategy for one defragmentation session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefragmentationOptions {
    pub strategy: DefragmentationStrategy,
    /// Maximum bytes moved in one backend pass; `0` leaves the limit to the backend.
    pub max_bytes_per_pass: u64,
    /// Maximum allocations moved in one backend pass; `0` leaves the limit to the backend.
    pub max_allocations_per_pass: u32,
    /// Upper bound on backend passes; must be greater than zero.
    pub max_passes: u32,
}

impl Default for DefragmentationOptions {
    fn default() -> Self {
        Self {
            strategy: DefragmentationStrategy::Balanced,
            max_bytes_per_pass: 0,
            max_allocations_per_pass: 0,
            max_passes: 8,
        }
    }
}

/// Result summary of one defragmentation session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DefragmentationStats {
    /// Allocations moved successfully by the backend.
    pub allocations_moved: u32,
    /// Total allocation bytes copied while moving.
    pub bytes_moved: u64,
    /// Empty native memory blocks released after compaction.
    pub device_memory_blocks_freed: u32,
    /// Bytes released with the freed native memory blocks.
    pub bytes_freed: u64,
    /// Proposed moves ignored because the allocation was locked, mapped,
    /// unsupported, or otherwise not safely movable.
    pub allocations_ignored: u32,
}

/// Severity of GPU memory budget pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryPressureLevel {
    None,
    Moderate,
    High,
    Critical,
}

/// Thresholds and hysteresis used to classify heap pressure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemoryBudgetPolicy {
    /// Utilization ratio that enters `Moderate` pressure.
    pub moderate_ratio: f32,
    /// Utilization ratio that enters `High` pressure.
    pub high_ratio: f32,
    /// Utilization ratio that enters `Critical` pressure.
    pub critical_ratio: f32,
    /// Minimum remaining budget that triggers at least `High` pressure.
    pub reservation_bytes: u64,
    /// Utilization that must be recovered before a level may step down.
    pub hysteresis_ratio: f32,
}

impl Default for MemoryBudgetPolicy {
    fn default() -> Self {
        Self {
            moderate_ratio: 0.75,
            high_ratio: 0.90,
            critical_ratio: 0.98,
            reservation_bytes: 0,
            hysteresis_ratio: 0.05,
        }
    }
}

impl MemoryBudgetPolicy {
    /// Validate thresholds before using the policy.
    pub fn validate(&self) -> Result<(), RhiError> {
        let ratios = [
            ("moderate_ratio", self.moderate_ratio),
            ("high_ratio", self.high_ratio),
            ("critical_ratio", self.critical_ratio),
            ("hysteresis_ratio", self.hysteresis_ratio),
        ];
        for (name, value) in ratios {
            if !value.is_finite() || value < 0.0 || value > 1.0 {
                return Err(RhiError::InvalidArgument(format!(
                    "memory budget policy {name} must be finite and within [0, 1]"
                )));
            }
        }
        if self.moderate_ratio <= 0.0 {
            return Err(RhiError::InvalidArgument(
                "memory budget policy moderate_ratio must be greater than zero".to_string(),
            ));
        }
        if self.high_ratio < self.moderate_ratio || self.critical_ratio < self.high_ratio {
            return Err(RhiError::InvalidArgument(
                "memory budget policy thresholds must be non-decreasing".to_string(),
            ));
        }
        Ok(())
    }

    /// Evaluate raw (non-hysteretic) pressure for a heap budget snapshot.
    pub fn evaluate(&self, budgets: &[MemoryHeapBudget]) -> MemoryPressureStatus {
        let heaps: Vec<MemoryHeapPressure> = budgets
            .iter()
            .map(|budget| evaluate_heap(self, budget))
            .collect();
        let worst = heaps
            .iter()
            .enumerate()
            .max_by(|(left_index, left), (right_index, right)| {
                left.level
                    .cmp(&right.level)
                    .then_with(|| left.utilization.total_cmp(&right.utilization))
                    .then_with(|| right_index.cmp(left_index))
            })
            .map(|(_, heap)| *heap);
        match worst {
            Some(heap) => MemoryPressureStatus {
                level: heap.level,
                heap_index: Some(heap.heap_index),
                usage_bytes: heap.usage_bytes,
                budget_bytes: heap.budget_bytes,
                headroom_bytes: heap.headroom_bytes,
                utilization: heap.utilization,
                heaps,
            },
            None => MemoryPressureStatus {
                level: MemoryPressureLevel::None,
                heap_index: None,
                usage_bytes: 0,
                budget_bytes: 0,
                headroom_bytes: 0,
                utilization: 0.0,
                heaps,
            },
        }
    }

    /// Evaluate pressure relative to a previously reported level, applying
    /// policy hysteresis for level downgrades.
    pub fn evaluate_with_hysteresis(
        &self,
        budgets: &[MemoryHeapBudget],
        previous_level: MemoryPressureLevel,
    ) -> MemoryPressureStatus {
        let mut status = self.evaluate(budgets);
        if status.level < previous_level {
            let previous_threshold = match previous_level {
                MemoryPressureLevel::None => 0.0,
                MemoryPressureLevel::Moderate => self.moderate_ratio,
                MemoryPressureLevel::High => self.high_ratio,
                MemoryPressureLevel::Critical => self.critical_ratio,
            };
            let release_threshold = (previous_threshold - self.hysteresis_ratio).max(0.0);
            if status.utilization >= release_threshold {
                status.level = previous_level;
            }
        }
        status
    }
}

/// Pressure classification for one memory heap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemoryHeapPressure {
    pub heap_index: u32,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
    pub headroom_bytes: u64,
    pub utilization: f32,
    pub level: MemoryPressureLevel,
}

/// Aggregate pressure snapshot with the worst-heap summary.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryPressureStatus {
    pub level: MemoryPressureLevel,
    pub heap_index: Option<u32>,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
    pub headroom_bytes: u64,
    pub utilization: f32,
    pub heaps: Vec<MemoryHeapPressure>,
}

impl Default for MemoryPressureStatus {
    fn default() -> Self {
        Self {
            level: MemoryPressureLevel::None,
            heap_index: None,
            usage_bytes: 0,
            budget_bytes: 0,
            headroom_bytes: 0,
            utilization: 0.0,
            heaps: Vec::new(),
        }
    }
}

/// Result of polling a [`MemoryBudgetMonitor`].
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryPressureEvent {
    pub status: MemoryPressureStatus,
    pub previous_level: MemoryPressureLevel,
    pub level_changed: bool,
}

/// Polling pressure monitor with configurable thresholds and hysteresis.
#[derive(Debug)]
pub struct MemoryBudgetMonitor<'a> {
    device: &'a Device,
    policy: MemoryBudgetPolicy,
    last_level: MemoryPressureLevel,
    status: MemoryPressureStatus,
}

impl<'a> MemoryBudgetMonitor<'a> {
    pub fn new(device: &'a Device, policy: MemoryBudgetPolicy) -> Result<Self, RhiError> {
        policy.validate()?;
        Ok(Self {
            device,
            policy,
            last_level: MemoryPressureLevel::None,
            status: MemoryPressureStatus::default(),
        })
    }

    pub fn policy(&self) -> MemoryBudgetPolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: MemoryBudgetPolicy) -> Result<(), RhiError> {
        policy.validate()?;
        self.policy = policy;
        self.last_level = MemoryPressureLevel::None;
        Ok(())
    }

    pub fn status(&self) -> &MemoryPressureStatus {
        &self.status
    }

    /// Query current heap budgets and report the stabilized pressure level.
    pub fn poll(&mut self) -> Result<MemoryPressureEvent, RhiError> {
        let budgets = self.device.memory_heap_budgets()?;
        let status = self
            .policy
            .evaluate_with_hysteresis(&budgets, self.last_level);
        let previous_level = self.last_level;
        self.last_level = status.level;
        let level_changed = status.level != previous_level;
        self.status = status.clone();
        Ok(MemoryPressureEvent {
            status,
            previous_level,
            level_changed,
        })
    }
}

fn evaluate_heap(policy: &MemoryBudgetPolicy, budget: &MemoryHeapBudget) -> MemoryHeapPressure {
    let (utilization, headroom_bytes) = if budget.budget_bytes == 0 {
        if budget.usage_bytes == 0 {
            (0.0, 0)
        } else {
            (1.0, 0)
        }
    } else {
        let ratio = budget.usage_bytes as f32 / budget.budget_bytes as f32;
        (
            ratio,
            budget.budget_bytes.saturating_sub(budget.usage_bytes),
        )
    };
    let mut level = if utilization >= policy.critical_ratio {
        MemoryPressureLevel::Critical
    } else if utilization >= policy.high_ratio {
        MemoryPressureLevel::High
    } else if utilization >= policy.moderate_ratio {
        MemoryPressureLevel::Moderate
    } else {
        MemoryPressureLevel::None
    };
    if policy.reservation_bytes > 0
        && budget.budget_bytes > 0
        && headroom_bytes <= policy.reservation_bytes
        && level < MemoryPressureLevel::High
    {
        level = MemoryPressureLevel::High;
    }
    MemoryHeapPressure {
        heap_index: budget.heap_index,
        usage_bytes: budget.usage_bytes,
        budget_bytes: budget.budget_bytes,
        headroom_bytes,
        utilization,
        level,
    }
}

/// Lightweight view exposing explicit allocation management and budget
/// queries for one device.
#[derive(Debug, Clone, Copy)]
pub struct MemoryManager<'a> {
    device: &'a Device,
}

impl<'a> MemoryManager<'a> {
    pub const fn new(device: &'a Device) -> Self {
        Self { device }
    }

    pub fn create_allocation(&self, desc: AllocationDesc) -> Result<AllocationHandle, RhiError> {
        self.device.create_allocation(desc)
    }

    pub fn destroy_allocation(&self, handle: AllocationHandle) -> Result<(), RhiError> {
        self.device.destroy_allocation(handle)
    }

    pub fn allocation_info(&self, handle: AllocationHandle) -> Result<AllocationInfo, RhiError> {
        self.device.allocation_info(handle)
    }

    pub fn map_allocation(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<MappedAllocation<'_>, RhiError> {
        self.device.map_allocation(handle, offset, size)
    }

    pub fn statistics(&self) -> Result<MemoryStatistics, RhiError> {
        self.device.memory_statistics()
    }

    pub fn heap_budgets(&self) -> Result<Vec<MemoryHeapBudget>, RhiError> {
        self.device.memory_heap_budgets()
    }

    /// Run backend defragmentation to compact allocator blocks where safe.
    pub fn defragment(
        &self,
        options: DefragmentationOptions,
    ) -> Result<DefragmentationStats, RhiError> {
        self.device.defragment_memory(options)
    }

    /// Evaluate current heap budgets once using the supplied policy.
    pub fn pressure_status(
        &self,
        policy: &MemoryBudgetPolicy,
    ) -> Result<MemoryPressureStatus, RhiError> {
        self.device.memory_pressure_status(policy)
    }

    /// Create a polling pressure monitor for this device.
    pub fn budget_monitor(
        &self,
        policy: MemoryBudgetPolicy,
    ) -> Result<MemoryBudgetMonitor<'a>, RhiError> {
        MemoryBudgetMonitor::new(self.device, policy)
    }
}

fn normalize_allocation_desc(desc: &AllocationDesc) -> Result<AllocationDesc, RhiError> {
    if desc.size == 0 {
        return Err(RhiError::InvalidArgument(
            "allocation size must be greater than zero".to_string(),
        ));
    }
    let alignment = desc.alignment.max(1);
    if !alignment.is_power_of_two() {
        return Err(RhiError::InvalidArgument(format!(
            "allocation alignment {alignment} must be a power of two"
        )));
    }
    Ok(AllocationDesc { alignment, ..*desc })
}

impl Device {
    /// Access explicit allocation management and memory budget queries.
    pub fn memory_manager(&self) -> MemoryManager<'_> {
        MemoryManager::new(self)
    }

    /// Run backend defragmentation to compact allocator blocks where safe.
    pub fn defragment_memory(
        &self,
        options: DefragmentationOptions,
    ) -> Result<DefragmentationStats, RhiError> {
        if options.max_passes == 0 {
            return Err(RhiError::InvalidArgument(
                "defragmentation max_passes must be greater than zero".to_string(),
            ));
        }
        if let Some(backend) = &self.backend_device {
            backend
                .defragment_memory(&options)?
                .ok_or(RhiError::UnsupportedFeature {
                    feature: "memory defragmentation",
                })
        } else {
            // The validation/null backend has no native allocator state to
            // compact; explicit allocation bookkeeping stays valid.
            Ok(DefragmentationStats::default())
        }
    }

    /// Evaluate current heap budgets once using the supplied policy.
    pub fn memory_pressure_status(
        &self,
        policy: &MemoryBudgetPolicy,
    ) -> Result<MemoryPressureStatus, RhiError> {
        policy.validate()?;
        let budgets = self.memory_heap_budgets()?;
        Ok(policy.evaluate(&budgets))
    }

    /// Create a polling pressure monitor with hysteresis for this device.
    pub fn memory_budget_monitor(
        &self,
        policy: MemoryBudgetPolicy,
    ) -> Result<MemoryBudgetMonitor<'_>, RhiError> {
        MemoryBudgetMonitor::new(self, policy)
    }

    /// Reserve an explicit allocation that can later be bound to one buffer
    /// or texture.
    pub fn create_allocation(&self, desc: AllocationDesc) -> Result<AllocationHandle, RhiError> {
        let desc = normalize_allocation_desc(&desc)?;
        let host_data = if self.backend_device.is_none()
            && matches!(desc.memory, MemoryKind::Upload | MemoryKind::Readback)
        {
            let size = usize::try_from(desc.size).map_err(|_| {
                RhiError::InvalidArgument(format!(
                    "allocation size {} does not fit host address space",
                    desc.size
                ))
            })?;
            Some(vec![0u8; size])
        } else {
            None
        };
        let handle = {
            let mut state = self.lock_state();
            state.allocations.insert(AllocationResource {
                desc,
                mapped: false,
                bound: false,
                host_data,
            })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_allocation(handle, &desc)
        {
            self.lock_state().allocations.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_allocation(&self, handle: AllocationHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            let allocation = state
                .allocations
                .get(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if allocation.mapped {
                return Err(RhiError::ResourceInUse("allocation is still mapped"));
            }
            if allocation.bound {
                return Err(RhiError::ResourceInUse(
                    "allocation is still bound to a resource",
                ));
            }
            state
                .allocations
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_allocation(handle)
        {
            self.lock_state().allocations.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn allocation_info(&self, handle: AllocationHandle) -> Result<AllocationInfo, RhiError> {
        let state = self.lock_state();
        let allocation = state
            .allocations
            .get(handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        Ok(AllocationInfo {
            size: allocation.desc.size,
            alignment: allocation.desc.alignment,
            memory: allocation.desc.memory,
            dedicated: allocation.desc.dedicated,
            mapped: allocation.mapped,
        })
    }

    /// Map a host-visible explicit allocation subrange for CPU access.
    pub fn map_allocation(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<MappedAllocation<'_>, RhiError> {
        if size == 0 {
            return Err(RhiError::InvalidArgument(
                "mapped allocation range size must be greater than zero".to_string(),
            ));
        }
        let end = offset.checked_add(size).ok_or_else(|| {
            RhiError::InvalidArgument("mapped allocation range overflows".to_string())
        })?;
        let len = usize::try_from(size).map_err(|_| {
            RhiError::InvalidArgument(format!(
                "mapped allocation range size {size} does not fit host address space"
            ))
        })?;
        let null_mapped_ptr = {
            let mut state = self.lock_state();
            let allocation = state
                .allocations
                .get_mut(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if !matches!(
                allocation.desc.memory,
                MemoryKind::Upload | MemoryKind::Readback
            ) {
                return Err(RhiError::InvalidArgument(format!(
                    "allocation memory class {:?} is not host mappable",
                    allocation.desc.memory
                )));
            }
            if end > allocation.desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "mapped allocation range [{offset}, {end}) exceeds allocation size {}",
                    allocation.desc.size
                )));
            }
            if allocation.mapped {
                return Err(RhiError::ResourceInUse("allocation is already mapped"));
            }
            allocation.mapped = true;
            if self.backend_device.is_none() {
                let host_data = allocation
                    .host_data
                    .as_mut()
                    .ok_or(RhiError::InvalidArgument(
                        "allocation has no host-visible memory".to_string(),
                    ))?;
                // SAFETY: `offset + size <= desc.size`, which matches host_data len.
                Some(unsafe { host_data.as_mut_ptr().add(offset as usize) })
            } else {
                None
            }
        };
        let ptr = if let Some(backend) = &self.backend_device {
            match backend.map_allocation(handle, offset, size) {
                Ok(ptr) if !ptr.is_null() => ptr,
                Ok(_) => {
                    if let Some(allocation) = self.lock_state().allocations.get_mut(handle) {
                        allocation.mapped = false;
                    }
                    return Err(RhiError::BackendInitFailed(
                        "backend returned a null mapped allocation pointer".to_string(),
                    ));
                }
                Err(error) => {
                    if let Some(allocation) = self.lock_state().allocations.get_mut(handle) {
                        allocation.mapped = false;
                    }
                    return Err(error);
                }
            }
        } else {
            null_mapped_ptr.expect("null backend path computed a host pointer")
        };
        Ok(MappedAllocation {
            device: self,
            handle,
            offset,
            len,
            ptr,
        })
    }

    pub(crate) fn unmap_allocation_inner(&self, handle: AllocationHandle) -> Result<(), RhiError> {
        {
            let mut state = self.lock_state();
            let allocation = state
                .allocations
                .get_mut(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if !allocation.mapped {
                return Err(RhiError::InvalidArgument(
                    "allocation is not mapped".to_string(),
                ));
            }
            allocation.mapped = false;
        }
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.unmap_allocation(handle)
        {
            if let Some(allocation) = self.lock_state().allocations.get_mut(handle) {
                allocation.mapped = true;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Flush bytes of an allocation (relative to allocation start) to the device.
    pub fn flush_allocation_range(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let allocation_size = {
            let state = self.lock_state();
            let allocation = state
                .allocations
                .get(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if matches!(
                allocation.desc.memory,
                MemoryKind::DeviceLocal | MemoryKind::Lazy
            ) {
                return Err(RhiError::InvalidArgument(format!(
                    "allocation memory class {:?} is not host visible",
                    allocation.desc.memory
                )));
            }
            allocation.desc.size
        };
        validate_allocation_range(offset, size, allocation_size, "flush")?;
        if let Some(backend) = &self.backend_device {
            backend.flush_allocation_range(handle, offset, size)?;
        }
        Ok(())
    }

    /// Invalidate bytes of an allocation (relative to allocation start) so
    /// host reads observe device writes.
    pub fn invalidate_allocation_range(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let allocation_size = {
            let state = self.lock_state();
            let allocation = state
                .allocations
                .get(handle)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if matches!(
                allocation.desc.memory,
                MemoryKind::DeviceLocal | MemoryKind::Lazy
            ) {
                return Err(RhiError::InvalidArgument(format!(
                    "allocation memory class {:?} is not host visible",
                    allocation.desc.memory
                )));
            }
            allocation.desc.size
        };
        validate_allocation_range(offset, size, allocation_size, "invalidate")?;
        if let Some(backend) = &self.backend_device {
            backend.invalidate_allocation_range(handle, offset, size)?;
        }
        Ok(())
    }

    /// Create a buffer bound to a caller-owned explicit allocation.
    pub fn create_buffer_with_allocation(
        &self,
        desc: BufferDesc,
        allocation: AllocationHandle,
    ) -> Result<BufferHandle, RhiError> {
        validate_buffer_desc(&self.caps(), &desc)?;
        let handle = {
            let mut state = self.lock_state();
            let allocation_resource = state
                .allocations
                .get(allocation)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if allocation_resource.desc.memory != desc.memory {
                return Err(RhiError::InvalidArgument(format!(
                    "allocation memory class {:?} does not match buffer memory class {:?}",
                    allocation_resource.desc.memory, desc.memory
                )));
            }
            if allocation_resource.mapped {
                return Err(RhiError::ResourceInUse("allocation is still mapped"));
            }
            if allocation_resource.bound {
                return Err(RhiError::ResourceInUse(
                    "allocation is already bound to a resource",
                ));
            }
            if desc.size > allocation_resource.desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "buffer size {} exceeds allocation size {}",
                    desc.size, allocation_resource.desc.size
                )));
            }
            state
                .allocations
                .get_mut(allocation)
                .expect("allocation validated above")
                .bound = true;
            state.buffers.insert(BufferResource {
                desc: desc.clone(),
                mapped: false,
                host_data: None,
                allocation: Some(allocation),
            })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_buffer_with_allocation(handle, &desc, allocation)
        {
            let mut state = self.lock_state();
            state.buffers.remove(handle);
            if let Some(resource) = state.allocations.get_mut(allocation) {
                resource.bound = false;
            }
            return Err(error);
        }
        Ok(handle)
    }

    /// Create a texture bound to a caller-owned explicit allocation.
    pub fn create_texture_with_allocation(
        &self,
        desc: TextureDesc,
        allocation: AllocationHandle,
    ) -> Result<TextureHandle, RhiError> {
        validate_texture_desc(&self.caps(), &desc)?;
        let subresources = desc.mip_levels as usize * array_layer_count(&desc) as usize;
        let layouts = vec![desc.initial_state.layout; subresources];
        let handle = {
            let mut state = self.lock_state();
            let allocation_resource = state
                .allocations
                .get(allocation)
                .ok_or(RhiError::InvalidHandle("allocation"))?;
            if allocation_resource.desc.memory != desc.memory {
                return Err(RhiError::InvalidArgument(format!(
                    "allocation memory class {:?} does not match texture memory class {:?}",
                    allocation_resource.desc.memory, desc.memory
                )));
            }
            if allocation_resource.mapped {
                return Err(RhiError::ResourceInUse("allocation is still mapped"));
            }
            if allocation_resource.bound {
                return Err(RhiError::ResourceInUse(
                    "allocation is already bound to a resource",
                ));
            }
            state
                .allocations
                .get_mut(allocation)
                .expect("allocation validated above")
                .bound = true;
            state.textures.insert(TextureResource {
                desc: desc.clone(),
                layouts,
                swapchain_owned: false,
                allocation: Some(allocation),
            })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_texture_with_allocation(handle, &desc, allocation)
        {
            let mut state = self.lock_state();
            state.textures.remove(handle);
            if let Some(resource) = state.allocations.get_mut(allocation) {
                resource.bound = false;
            }
            return Err(error);
        }
        Ok(handle)
    }
}

fn validate_allocation_range(
    offset: u64,
    size: u64,
    allocation_size: u64,
    operation: &'static str,
) -> Result<(), RhiError> {
    if size == 0 {
        return Err(RhiError::InvalidArgument(format!(
            "allocation {operation} size must be greater than zero"
        )));
    }
    let end = offset.checked_add(size).ok_or_else(|| {
        RhiError::InvalidArgument(format!("allocation {operation} range overflows"))
    })?;
    if end > allocation_size {
        return Err(RhiError::InvalidArgument(format!(
            "allocation {operation} range [{offset}, {end}) exceeds allocation size {allocation_size}"
        )));
    }
    Ok(())
}
