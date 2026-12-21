#define VK_NO_PROTOTYPES
#define VMA_STATIC_VULKAN_FUNCTIONS 0
#define VMA_DYNAMIC_VULKAN_FUNCTIONS 1
#define VMA_VULKAN_VERSION 1002000
#define VMA_EXTERNAL_MEMORY 0
#define VMA_EXTERNAL_MEMORY_WIN32 0
#define VMA_IMPLEMENTATION

#include "resonate-vma-sys/src/lib.rs.h"

#include <cstdint>
#include <vector>

#include "vk_mem_alloc.h"

namespace resonate {
namespace vma {
namespace {

template <typename T>
T from_u64(std::uint64_t value) {
    return reinterpret_cast<T>(static_cast<std::uintptr_t>(value));
}

template <typename T>
std::uint64_t to_u64(T value) {
    return static_cast<std::uint64_t>(reinterpret_cast<std::uintptr_t>(value));
}

VmaAllocationCreateInfo allocation_create_info(std::uint8_t memory_class, bool dedicated) {
    VmaAllocationCreateInfo info{};
    switch (memory_class) {
        case 0: // DeviceLocal
            info.usage = VMA_MEMORY_USAGE_UNKNOWN;
            info.requiredFlags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
            break;
        case 1: // Upload
            info.usage = VMA_MEMORY_USAGE_UNKNOWN;
            info.requiredFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
            info.preferredFlags = VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
            info.flags = VMA_ALLOCATION_CREATE_HOST_ACCESS_SEQUENTIAL_WRITE_BIT;
            break;
        case 2: // Readback
            info.usage = VMA_MEMORY_USAGE_UNKNOWN;
            info.requiredFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
            info.preferredFlags =
                VK_MEMORY_PROPERTY_HOST_CACHED_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
            info.flags = VMA_ALLOCATION_CREATE_HOST_ACCESS_RANDOM_BIT;
            break;
        case 3: // Lazy
            info.usage = VMA_MEMORY_USAGE_GPU_LAZILY_ALLOCATED;
            break;
        default:
            info.usage = VMA_MEMORY_USAGE_GPU_ONLY;
            break;
    }
    if (dedicated) {
        info.flags |= VMA_ALLOCATION_CREATE_DEDICATED_MEMORY_BIT;
    }
    return info;
}

AllocationOutcome allocation_failure(std::int32_t result) {
    AllocationOutcome outcome{};
    outcome.result = result;
    return outcome;
}

struct DefragPassState {
    VmaDefragmentationPassMoveInfo info{};
};

VmaDefragmentationContext defrag_context(std::uint64_t context) {
    return from_u64<VmaDefragmentationContext>(context);
}

DefragPassState* defrag_pass(std::uint64_t pass) {
    return reinterpret_cast<DefragPassState*>(static_cast<std::uintptr_t>(pass));
}

} // namespace

AllocatorOutcome create_allocator(std::uint64_t instance,
                                  std::uint64_t physical_device,
                                  std::uint64_t device,
                                  std::uint64_t get_instance_proc_addr,
                                  std::uint64_t get_device_proc_addr,
                                  std::uint32_t api_version,
                                  bool memory_budget) {
    VmaVulkanFunctions functions{};
    functions.vkGetInstanceProcAddr =
        from_u64<PFN_vkGetInstanceProcAddr>(get_instance_proc_addr);
    functions.vkGetDeviceProcAddr = from_u64<PFN_vkGetDeviceProcAddr>(get_device_proc_addr);

    VmaAllocatorCreateInfo info{};
    info.flags = memory_budget ? VMA_ALLOCATOR_CREATE_EXT_MEMORY_BUDGET_BIT : 0;
    info.physicalDevice = from_u64<VkPhysicalDevice>(physical_device);
    info.device = from_u64<VkDevice>(device);
    info.instance = from_u64<VkInstance>(instance);
    info.vulkanApiVersion = api_version;
    info.pVulkanFunctions = &functions;

    VmaAllocator allocator = VK_NULL_HANDLE;
    VkResult result = vmaCreateAllocator(&info, &allocator);
    AllocatorOutcome outcome{};
    outcome.result = result;
    outcome.allocator = to_u64(allocator);
    return outcome;
}

void destroy_allocator(std::uint64_t allocator) noexcept {
    vmaDestroyAllocator(from_u64<VmaAllocator>(allocator));
}

AllocationOutcome allocate_buffer(std::uint64_t allocator,
                                 std::uint64_t buffer,
                                 std::uint8_t memory_class,
                                 bool dedicated) {
    VmaAllocation allocation = VK_NULL_HANDLE;
    VmaAllocationInfo info{};
    VmaAllocationCreateInfo create_info = allocation_create_info(memory_class, dedicated);
    VkResult result = vmaAllocateMemoryForBuffer(
        from_u64<VmaAllocator>(allocator),
        from_u64<VkBuffer>(buffer),
        &create_info,
        &allocation,
        &info);
    if (result != VK_SUCCESS) {
        return allocation_failure(result);
    }
    AllocationOutcome outcome{};
    outcome.result = VK_SUCCESS;
    outcome.allocation = to_u64(allocation);
    outcome.offset = info.offset;
    outcome.size = info.size;
    outcome.memory_type_index = info.memoryType;
    return outcome;
}

AllocationOutcome allocate_image(std::uint64_t allocator,
                                std::uint64_t image,
                                std::uint8_t memory_class,
                                bool dedicated) {
    VmaAllocation allocation = VK_NULL_HANDLE;
    VmaAllocationInfo info{};
    VmaAllocationCreateInfo create_info = allocation_create_info(memory_class, dedicated);
    VkResult result = vmaAllocateMemoryForImage(
        from_u64<VmaAllocator>(allocator),
        from_u64<VkImage>(image),
        &create_info,
        &allocation,
        &info);
    if (result != VK_SUCCESS) {
        return allocation_failure(result);
    }
    AllocationOutcome outcome{};
    outcome.result = VK_SUCCESS;
    outcome.allocation = to_u64(allocation);
    outcome.offset = info.offset;
    outcome.size = info.size;
    outcome.memory_type_index = info.memoryType;
    return outcome;
}

AllocationOutcome allocate_memory(std::uint64_t allocator,
                                  std::uint64_t size,
                                  std::uint64_t alignment,
                                  std::uint32_t memory_type_bits,
                                  std::uint8_t memory_class,
                                  bool dedicated) {
    VmaAllocation allocation = VK_NULL_HANDLE;
    VmaAllocationInfo info{};
    VmaAllocationCreateInfo create_info = allocation_create_info(memory_class, dedicated);
    VkMemoryRequirements requirements{};
    requirements.size = size;
    requirements.alignment = alignment;
    requirements.memoryTypeBits = memory_type_bits;
    VkResult result = vmaAllocateMemory(
        from_u64<VmaAllocator>(allocator),
        &requirements,
        &create_info,
        &allocation,
        &info);
    if (result != VK_SUCCESS) {
        return allocation_failure(result);
    }
    AllocationOutcome outcome{};
    outcome.result = VK_SUCCESS;
    outcome.allocation = to_u64(allocation);
    outcome.offset = info.offset;
    outcome.size = info.size;
    outcome.memory_type_index = info.memoryType;
    return outcome;
}

AllocationOutcome allocation_details(std::uint64_t allocator,
                                     std::uint64_t allocation) noexcept {
    AllocationOutcome outcome{};
    VmaAllocationInfo info{};
    vmaGetAllocationInfo(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        &info);
    outcome.result = VK_SUCCESS;
    outcome.allocation = allocation;
    outcome.offset = info.offset;
    outcome.size = info.size;
    outcome.memory_type_index = info.memoryType;
    return outcome;
}

std::int32_t bind_buffer(std::uint64_t allocator,
                         std::uint64_t allocation,
                         std::uint64_t buffer) {
    return vmaBindBufferMemory(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        from_u64<VkBuffer>(buffer));
}

std::int32_t bind_image(std::uint64_t allocator,
                        std::uint64_t allocation,
                        std::uint64_t image) {
    return vmaBindImageMemory(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        from_u64<VkImage>(image));
}

void free_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept {
    vmaFreeMemory(from_u64<VmaAllocator>(allocator), from_u64<VmaAllocation>(allocation));
}

std::uint64_t device_memory(std::uint64_t allocator, std::uint64_t allocation) noexcept {
    VmaAllocationInfo info{};
    vmaGetAllocationInfo(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        &info);
    return to_u64(info.deviceMemory);
}

MapOutcome map_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept {
    void* data = nullptr;
    VkResult result = vmaMapMemory(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        &data);
    MapOutcome outcome{};
    outcome.result = result;
    outcome.data = to_u64(data);
    return outcome;
}

void unmap_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept {
    vmaUnmapMemory(from_u64<VmaAllocator>(allocator), from_u64<VmaAllocation>(allocation));
}

std::int32_t flush_allocation(std::uint64_t allocator,
                              std::uint64_t allocation,
                              std::uint64_t offset,
                              std::uint64_t size) noexcept {
    return vmaFlushAllocation(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        offset,
        size);
}

std::int32_t invalidate_allocation(std::uint64_t allocator,
                                   std::uint64_t allocation,
                                   std::uint64_t offset,
                                   std::uint64_t size) noexcept {
    return vmaInvalidateAllocation(
        from_u64<VmaAllocator>(allocator),
        from_u64<VmaAllocation>(allocation),
        offset,
        size);
}

StatisticsOutcome statistics(std::uint64_t allocator) noexcept {
    VmaTotalStatistics total{};
    vmaCalculateStatistics(from_u64<VmaAllocator>(allocator), &total);
    StatisticsOutcome outcome{};
    outcome.block_count = total.total.statistics.blockCount;
    outcome.allocation_count = total.total.statistics.allocationCount;
    outcome.block_bytes = total.total.statistics.blockBytes;
    outcome.allocation_bytes = total.total.statistics.allocationBytes;
    outcome.unused_range_count = total.total.unusedRangeCount;
    return outcome;
}

BudgetOutcome heap_budget(std::uint64_t allocator,
                          std::uint32_t heap_count,
                          std::uint32_t heap_index) noexcept {
    BudgetOutcome outcome{};
    if (heap_count == 0 || heap_index >= heap_count) {
        return outcome;
    }
    const std::size_t count = static_cast<std::size_t>(heap_count);
    std::vector<VmaBudget> budgets(count);
    vmaGetHeapBudgets(from_u64<VmaAllocator>(allocator), budgets.data());
    const VmaBudget& budget = budgets[static_cast<std::size_t>(heap_index)];
    outcome.block_count = budget.statistics.blockCount;
    outcome.allocation_count = budget.statistics.allocationCount;
    outcome.block_bytes = budget.statistics.blockBytes;
    outcome.allocation_bytes = budget.statistics.allocationBytes;
    outcome.usage_bytes = budget.usage;
    outcome.budget_bytes = budget.budget;
    return outcome;
}

DefragBeginOutcome begin_defragmentation(std::uint64_t allocator,
                                         std::uint32_t flags,
                                         std::uint64_t max_bytes_per_pass,
                                         std::uint32_t max_allocations_per_pass) {
    DefragBeginOutcome outcome{};
    VmaDefragmentationContext context = VK_NULL_HANDLE;
    VmaDefragmentationInfo info{};
    info.flags = flags;
    info.maxBytesPerPass = max_bytes_per_pass;
    info.maxAllocationsPerPass = max_allocations_per_pass;
    const VkResult result = vmaBeginDefragmentation(
        from_u64<VmaAllocator>(allocator), &info, &context);
    outcome.result = result;
    outcome.context = result == VK_SUCCESS ? to_u64(context) : 0;
    return outcome;
}

DefragPassOutcome begin_defragmentation_pass(std::uint64_t allocator,
                                             std::uint64_t context) {
    DefragPassOutcome outcome{};
    if (context == 0) {
        outcome.result = VK_ERROR_INITIALIZATION_FAILED;
        return outcome;
    }
    VmaDefragmentationPassMoveInfo info{};
    const VkResult result = vmaBeginDefragmentationPass(
        from_u64<VmaAllocator>(allocator), defrag_context(context), &info);
    outcome.result = result;
    if (result == VK_INCOMPLETE) {
        auto* state = new DefragPassState();
        state->info = info;
        outcome.pass = to_u64(state);
        outcome.move_count = info.moveCount;
    }
    return outcome;
}

DefragMoveOutcome defragmentation_move(std::uint64_t pass, std::uint32_t index) noexcept {
    DefragMoveOutcome outcome{};
    DefragPassState* state = defrag_pass(pass);
    if (state == nullptr || index >= state->info.moveCount) {
        return outcome;
    }
    const VmaDefragmentationMove& move = state->info.pMoves[index];
    outcome.src_allocation = to_u64(move.srcAllocation);
    outcome.dst_allocation = to_u64(move.dstTmpAllocation);
    return outcome;
}

void set_defragmentation_move_operation(std::uint64_t pass,
                                        std::uint32_t index,
                                        std::uint8_t operation) noexcept {
    DefragPassState* state = defrag_pass(pass);
    if (state == nullptr || index >= state->info.moveCount) {
        return;
    }
    VmaDefragmentationMove& move = state->info.pMoves[index];
    switch (operation) {
        case 0:
            move.operation = VMA_DEFRAGMENTATION_MOVE_OPERATION_COPY;
            break;
        case 1:
            move.operation = VMA_DEFRAGMENTATION_MOVE_OPERATION_IGNORE;
            break;
        case 2:
            move.operation = VMA_DEFRAGMENTATION_MOVE_OPERATION_DESTROY;
            break;
        default:
            break;
    }
}

std::int32_t end_defragmentation_pass(std::uint64_t allocator,
                                      std::uint64_t context,
                                      std::uint64_t pass) noexcept {
    DefragPassState* state = defrag_pass(pass);
    if (state == nullptr) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    const VkResult result = vmaEndDefragmentationPass(
        from_u64<VmaAllocator>(allocator), defrag_context(context), &state->info);
    delete state;
    return result;
}

std::int32_t abort_defragmentation_pass(std::uint64_t allocator,
                                        std::uint64_t context,
                                        std::uint64_t pass) noexcept {
    DefragPassState* state = defrag_pass(pass);
    if (state == nullptr) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if (state->info.pMoves != nullptr) {
        for (std::uint32_t index = 0; index < state->info.moveCount; ++index) {
            state->info.pMoves[index].operation = VMA_DEFRAGMENTATION_MOVE_OPERATION_IGNORE;
        }
    }
    const VkResult result = vmaEndDefragmentationPass(
        from_u64<VmaAllocator>(allocator), defrag_context(context), &state->info);
    delete state;
    return result;
}

DefragStatsOutcome end_defragmentation(std::uint64_t allocator,
                                       std::uint64_t context) noexcept {
    DefragStatsOutcome outcome{};
    if (context == 0) {
        return outcome;
    }
    VmaDefragmentationStats stats{};
    vmaEndDefragmentation(
        from_u64<VmaAllocator>(allocator), defrag_context(context), &stats);
    outcome.allocations_moved = stats.allocationsMoved;
    outcome.bytes_moved = stats.bytesMoved;
    outcome.device_memory_blocks_freed = stats.deviceMemoryBlocksFreed;
    outcome.bytes_freed = stats.bytesFreed;
    return outcome;
}

} // namespace vma
} // namespace resonate
