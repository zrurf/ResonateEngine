//! Thin bridge over Vulkan Memory Allocator (VMA) using raw Vulkan loader
//! function pointers. VMA source is materialized by Builder into
//! `.build/third_party/vma/v3.5.0`.

use std::fmt;

#[cxx::bridge(namespace = "resonate::vma")]
mod bridge {
    struct AllocatorOutcome {
        result: i32,
        allocator: u64,
    }

    struct AllocationOutcome {
        result: i32,
        allocation: u64,
        offset: u64,
        size: u64,
        memory_type_index: u32,
    }

    struct MapOutcome {
        result: i32,
        data: u64,
    }

    struct StatisticsOutcome {
        block_count: u32,
        allocation_count: u32,
        block_bytes: u64,
        allocation_bytes: u64,
        unused_range_count: u32,
    }

    struct BudgetOutcome {
        block_count: u32,
        allocation_count: u32,
        block_bytes: u64,
        allocation_bytes: u64,
        usage_bytes: u64,
        budget_bytes: u64,
    }

    struct DefragBeginOutcome {
        result: i32,
        context: u64,
    }

    struct DefragPassOutcome {
        result: i32,
        pass: u64,
        move_count: u32,
    }

    struct DefragMoveOutcome {
        src_allocation: u64,
        dst_allocation: u64,
    }

    struct DefragStatsOutcome {
        allocations_moved: u32,
        bytes_moved: u64,
        device_memory_blocks_freed: u32,
        bytes_freed: u64,
    }

    unsafe extern "C++" {
        include!("vma_bridge.h");

        fn create_allocator(
            instance: u64,
            physical_device: u64,
            device: u64,
            get_instance_proc_addr: u64,
            get_device_proc_addr: u64,
            api_version: u32,
            memory_budget: bool,
        ) -> AllocatorOutcome;
        fn destroy_allocator(allocator: u64);
        fn allocate_buffer(
            allocator: u64,
            buffer: u64,
            memory_class: u8,
            dedicated: bool,
        ) -> AllocationOutcome;
        fn allocate_image(
            allocator: u64,
            image: u64,
            memory_class: u8,
            dedicated: bool,
        ) -> AllocationOutcome;
        fn allocate_memory(
            allocator: u64,
            size: u64,
            alignment: u64,
            memory_type_bits: u32,
            memory_class: u8,
            dedicated: bool,
        ) -> AllocationOutcome;
        fn allocation_details(allocator: u64, allocation: u64) -> AllocationOutcome;
        fn bind_buffer(allocator: u64, allocation: u64, buffer: u64) -> i32;
        fn bind_image(allocator: u64, allocation: u64, image: u64) -> i32;
        fn free_allocation(allocator: u64, allocation: u64);
        fn device_memory(allocator: u64, allocation: u64) -> u64;
        fn map_allocation(allocator: u64, allocation: u64) -> MapOutcome;
        fn unmap_allocation(allocator: u64, allocation: u64);
        fn flush_allocation(allocator: u64, allocation: u64, offset: u64, size: u64) -> i32;
        fn invalidate_allocation(allocator: u64, allocation: u64, offset: u64, size: u64) -> i32;
        fn statistics(allocator: u64) -> StatisticsOutcome;
        fn heap_budget(allocator: u64, heap_count: u32, heap_index: u32) -> BudgetOutcome;
        fn begin_defragmentation(
            allocator: u64,
            flags: u32,
            max_bytes_per_pass: u64,
            max_allocations_per_pass: u32,
        ) -> DefragBeginOutcome;
        fn begin_defragmentation_pass(allocator: u64, context: u64) -> DefragPassOutcome;
        fn defragmentation_move(pass: u64, index: u32) -> DefragMoveOutcome;
        fn set_defragmentation_move_operation(pass: u64, index: u32, operation: u8);
        fn end_defragmentation_pass(allocator: u64, context: u64, pass: u64) -> i32;
        fn abort_defragmentation_pass(allocator: u64, context: u64, pass: u64) -> i32;
        fn end_defragmentation(allocator: u64, context: u64) -> DefragStatsOutcome;
    }
}

/// Error containing the raw Vulkan result code returned by VMA or Vulkan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmaError {
    pub result: i32,
}

impl fmt::Display for VmaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "VMA operation failed with VkResult {}",
            self.result
        )
    }
}

impl std::error::Error for VmaError {}

/// Semantic Vulkan memory class mapped onto VMA allocation flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MemoryClass {
    DeviceLocal = 0,
    Upload = 1,
    Readback = 2,
    Lazy = 3,
}

/// Aggregated VMA allocator statistics across all memory types and heaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Statistics {
    pub block_count: u32,
    pub allocation_count: u32,
    pub block_bytes: u64,
    pub allocation_bytes: u64,
    pub unused_range_count: u32,
}

/// VMA statistics and budget snapshot for one memory heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeapBudget {
    pub block_count: u32,
    pub allocation_count: u32,
    pub block_bytes: u64,
    pub allocation_bytes: u64,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
}

/// Result of one VMA allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocation {
    pub handle: u64,
    pub offset: u64,
    pub size: u64,
    pub memory_type_index: u32,
}

/// Defragmentation algorithm exposed by VMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum DefragmentationAlgorithm {
    Fast = 1,
    Balanced = 2,
    Full = 4,
    Extensive = 8,
}

/// Operation applied to one defragmentation move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DefragmentationMoveOperation {
    Copy = 0,
    Ignore = 1,
    Destroy = 2,
}

/// Aggregated statistics reported by a completed defragmentation session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DefragmentationStats {
    pub allocations_moved: u32,
    pub bytes_moved: u64,
    pub device_memory_blocks_freed: u32,
    pub bytes_freed: u64,
}

/// One allocation move proposed by a defragmentation pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefragmentationMove {
    pub src_allocation: u64,
    pub dst_allocation: u64,
}

/// Owned VMA allocator handle. Destroying this object frees VMA allocator
/// metadata; all allocations must be freed before dropping it.
#[derive(Debug)]
pub struct Allocator {
    raw: u64,
}

// SAFETY: VMA allocator operations are internally synchronized unless the
// externally synchronized creation flag is set, which this wrapper never uses.
unsafe impl Send for Allocator {}
unsafe impl Sync for Allocator {}

impl Allocator {
    /// Create a VMA allocator from raw Vulkan handles and loader entry points.
    ///
    /// Handles and function pointers are passed as pointer-sized integers to
    /// keep this crate independent from the engine's raw Vulkan FFI module.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        instance: u64,
        physical_device: u64,
        device: u64,
        get_instance_proc_addr: u64,
        get_device_proc_addr: u64,
        api_version: u32,
        memory_budget: bool,
    ) -> Result<Self, VmaError> {
        let outcome = bridge::create_allocator(
            instance,
            physical_device,
            device,
            get_instance_proc_addr,
            get_device_proc_addr,
            api_version,
            memory_budget,
        );
        if outcome.result != 0 || outcome.allocator == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(Self {
            raw: outcome.allocator,
        })
    }

    pub fn raw(&self) -> u64 {
        self.raw
    }

    /// Allocate and bind memory for an already created Vulkan buffer.
    pub fn allocate_buffer(
        &self,
        buffer: u64,
        memory_class: MemoryClass,
        dedicated: bool,
    ) -> Result<Allocation, VmaError> {
        let outcome = bridge::allocate_buffer(self.raw, buffer, memory_class as u8, dedicated);
        if outcome.result != 0 || outcome.allocation == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        let allocation = Allocation {
            handle: outcome.allocation,
            offset: outcome.offset,
            size: outcome.size,
            memory_type_index: outcome.memory_type_index,
        };
        let bind = bridge::bind_buffer(self.raw, allocation.handle, buffer);
        if bind != 0 {
            bridge::free_allocation(self.raw, allocation.handle);
            return Err(VmaError { result: bind });
        }
        Ok(allocation)
    }

    /// Allocate and bind memory for an already created Vulkan image.
    pub fn allocate_image(
        &self,
        image: u64,
        memory_class: MemoryClass,
        dedicated: bool,
    ) -> Result<Allocation, VmaError> {
        let outcome = bridge::allocate_image(self.raw, image, memory_class as u8, dedicated);
        if outcome.result != 0 || outcome.allocation == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        let allocation = Allocation {
            handle: outcome.allocation,
            offset: outcome.offset,
            size: outcome.size,
            memory_type_index: outcome.memory_type_index,
        };
        let bind = bridge::bind_image(self.raw, allocation.handle, image);
        if bind != 0 {
            bridge::free_allocation(self.raw, allocation.handle);
            return Err(VmaError { result: bind });
        }
        Ok(allocation)
    }

    /// Allocate explicit memory described by size, alignment, and memory type
    /// bits without binding it to a resource.
    pub fn allocate_memory(
        &self,
        size: u64,
        alignment: u64,
        memory_type_bits: u32,
        memory_class: MemoryClass,
        dedicated: bool,
    ) -> Result<Allocation, VmaError> {
        let outcome = bridge::allocate_memory(
            self.raw,
            size,
            alignment,
            memory_type_bits,
            memory_class as u8,
            dedicated,
        );
        if outcome.result != 0 || outcome.allocation == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(Allocation {
            handle: outcome.allocation,
            offset: outcome.offset,
            size: outcome.size,
            memory_type_index: outcome.memory_type_index,
        })
    }

    /// Query current offset, size, and memory type of an allocation.
    pub fn allocation_details(&self, allocation: u64) -> Result<Allocation, VmaError> {
        let outcome = bridge::allocation_details(self.raw, allocation);
        if outcome.result != 0 || outcome.allocation == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(Allocation {
            handle: outcome.allocation,
            offset: outcome.offset,
            size: outcome.size,
            memory_type_index: outcome.memory_type_index,
        })
    }

    /// Bind an already allocated buffer to an existing allocation.
    pub fn bind_buffer(&self, allocation: u64, buffer: u64) -> Result<(), VmaError> {
        let result = bridge::bind_buffer(self.raw, allocation, buffer);
        if result != 0 {
            return Err(VmaError { result });
        }
        Ok(())
    }

    /// Bind an already allocated image to an existing allocation.
    pub fn bind_image(&self, allocation: u64, image: u64) -> Result<(), VmaError> {
        let result = bridge::bind_image(self.raw, allocation, image);
        if result != 0 {
            return Err(VmaError { result });
        }
        Ok(())
    }

    /// Free one allocation. The bound Vulkan resource must already be destroyed.
    pub fn free_allocation(&self, allocation: u64) {
        bridge::free_allocation(self.raw, allocation);
    }

    /// Return the current `VkDeviceMemory` handle backing an allocation, if any.
    pub fn device_memory(&self, allocation: u64) -> u64 {
        bridge::device_memory(self.raw, allocation)
    }

    /// Map the whole allocation and return a pointer to its first byte.
    pub fn map(&self, allocation: u64) -> Result<*mut u8, VmaError> {
        let outcome = bridge::map_allocation(self.raw, allocation);
        if outcome.result != 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(outcome.data as usize as *mut u8)
    }

    /// Unmap one mapping previously acquired with [`Self::map`].
    pub fn unmap(&self, allocation: u64) {
        bridge::unmap_allocation(self.raw, allocation);
    }

    /// Flush a byte range relative to the start of the allocation.
    pub fn flush(&self, allocation: u64, offset: u64, size: u64) -> Result<(), VmaError> {
        let result = bridge::flush_allocation(self.raw, allocation, offset, size);
        if result != 0 {
            return Err(VmaError { result });
        }
        Ok(())
    }

    /// Invalidate a byte range relative to the start of the allocation.
    pub fn invalidate(&self, allocation: u64, offset: u64, size: u64) -> Result<(), VmaError> {
        let result = bridge::invalidate_allocation(self.raw, allocation, offset, size);
        if result != 0 {
            return Err(VmaError { result });
        }
        Ok(())
    }

    /// Return allocator-wide allocation/block statistics.
    pub fn statistics(&self) -> Statistics {
        let outcome = bridge::statistics(self.raw);
        Statistics {
            block_count: outcome.block_count,
            allocation_count: outcome.allocation_count,
            block_bytes: outcome.block_bytes,
            allocation_bytes: outcome.allocation_bytes,
            unused_range_count: outcome.unused_range_count,
        }
    }

    /// Return statistics and budget for one memory heap.
    pub fn heap_budget(&self, heap_count: u32, heap_index: u32) -> HeapBudget {
        let outcome = bridge::heap_budget(self.raw, heap_count, heap_index);
        HeapBudget {
            block_count: outcome.block_count,
            allocation_count: outcome.allocation_count,
            block_bytes: outcome.block_bytes,
            allocation_bytes: outcome.allocation_bytes,
            usage_bytes: outcome.usage_bytes,
            budget_bytes: outcome.budget_bytes,
        }
    }

    /// Begin a VMA defragmentation session over the default allocator pools.
    pub fn begin_defragmentation(
        &self,
        algorithm: DefragmentationAlgorithm,
        max_bytes_per_pass: u64,
        max_allocations_per_pass: u32,
    ) -> Result<Defragmentation, VmaError> {
        let outcome = bridge::begin_defragmentation(
            self.raw,
            algorithm as u32,
            max_bytes_per_pass,
            max_allocations_per_pass,
        );
        if outcome.result != 0 || outcome.context == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(Defragmentation {
            allocator: self.raw,
            context: outcome.context,
            finished: false,
        })
    }
}

/// Active VMA defragmentation session.
#[derive(Debug)]
pub struct Defragmentation {
    allocator: u64,
    context: u64,
    finished: bool,
}

impl Defragmentation {
    /// Begin the next defragmentation pass. Returns `None` when VMA reports
    /// that no further moves are possible.
    pub fn begin_pass(&self) -> Result<Option<DefragmentationPass>, VmaError> {
        let outcome = bridge::begin_defragmentation_pass(self.allocator, self.context);
        if outcome.result == 0 {
            return Ok(None);
        }
        if outcome.result != 5 || outcome.pass == 0 {
            return Err(VmaError {
                result: outcome.result,
            });
        }
        Ok(Some(DefragmentationPass {
            allocator: self.allocator,
            context: self.context,
            state: outcome.pass,
            move_count: outcome.move_count,
            ended: false,
        }))
    }

    /// Finish the session and return accumulated VMA move statistics.
    pub fn finish(mut self) -> DefragmentationStats {
        let outcome = bridge::end_defragmentation(self.allocator, self.context);
        self.finished = true;
        DefragmentationStats {
            allocations_moved: outcome.allocations_moved,
            bytes_moved: outcome.bytes_moved,
            device_memory_blocks_freed: outcome.device_memory_blocks_freed,
            bytes_freed: outcome.bytes_freed,
        }
    }
}

impl Drop for Defragmentation {
    fn drop(&mut self) {
        if !self.finished {
            let _ = bridge::end_defragmentation(self.allocator, self.context);
            self.finished = true;
        }
    }
}

/// One in-progress defragmentation pass whose moves can be accepted or ignored.
#[derive(Debug)]
pub struct DefragmentationPass {
    allocator: u64,
    context: u64,
    state: u64,
    move_count: u32,
    ended: bool,
}

impl DefragmentationPass {
    pub fn move_count(&self) -> u32 {
        self.move_count
    }

    /// Snapshot the moves proposed for this pass.
    pub fn moves(&self) -> Vec<DefragmentationMove> {
        (0..self.move_count)
            .map(|index| {
                let outcome = bridge::defragmentation_move(self.state, index);
                DefragmentationMove {
                    src_allocation: outcome.src_allocation,
                    dst_allocation: outcome.dst_allocation,
                }
            })
            .collect()
    }

    /// Override the operation for one move.
    pub fn set_operation(&mut self, index: u32, operation: DefragmentationMoveOperation) {
        debug_assert!(index < self.move_count);
        if index < self.move_count {
            bridge::set_defragmentation_move_operation(self.state, index, operation as u8);
        }
    }

    /// Commit the pass. Returns `true` when VMA reports more work remains.
    pub fn end(mut self) -> Result<bool, VmaError> {
        let result = bridge::end_defragmentation_pass(self.allocator, self.context, self.state);
        self.ended = true;
        match result {
            0 => Ok(false),
            5 => Ok(true),
            other => Err(VmaError { result: other }),
        }
    }
}

impl Drop for DefragmentationPass {
    fn drop(&mut self) {
        if !self.ended {
            let _ = bridge::abort_defragmentation_pass(self.allocator, self.context, self.state);
            self.ended = true;
        }
    }
}

impl Drop for Allocator {
    fn drop(&mut self) {
        if self.raw != 0 {
            bridge::destroy_allocator(self.raw);
            self.raw = 0;
        }
    }
}
