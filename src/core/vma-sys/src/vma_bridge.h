#pragma once

#include <cstdint>

namespace resonate {
namespace vma {

struct AllocatorOutcome;
struct AllocationOutcome;
struct MapOutcome;
struct StatisticsOutcome;
struct BudgetOutcome;
struct DefragBeginOutcome;
struct DefragPassOutcome;
struct DefragMoveOutcome;
struct DefragStatsOutcome;

AllocatorOutcome create_allocator(std::uint64_t instance,
                                  std::uint64_t physical_device,
                                  std::uint64_t device,
                                  std::uint64_t get_instance_proc_addr,
                                  std::uint64_t get_device_proc_addr,
                                  std::uint32_t api_version,
                                  bool memory_budget);
void destroy_allocator(std::uint64_t allocator) noexcept;

AllocationOutcome allocate_buffer(std::uint64_t allocator,
                                 std::uint64_t buffer,
                                 std::uint8_t memory_class,
                                 bool dedicated);
AllocationOutcome allocate_image(std::uint64_t allocator,
                                std::uint64_t image,
                                std::uint8_t memory_class,
                                bool dedicated);
AllocationOutcome allocate_memory(std::uint64_t allocator,
                                  std::uint64_t size,
                                  std::uint64_t alignment,
                                  std::uint32_t memory_type_bits,
                                  std::uint8_t memory_class,
                                  bool dedicated);
AllocationOutcome allocation_details(std::uint64_t allocator,
                                     std::uint64_t allocation) noexcept;
std::int32_t bind_buffer(std::uint64_t allocator,
                         std::uint64_t allocation,
                         std::uint64_t buffer);
std::int32_t bind_image(std::uint64_t allocator,
                        std::uint64_t allocation,
                        std::uint64_t image);
void free_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept;
std::uint64_t device_memory(std::uint64_t allocator, std::uint64_t allocation) noexcept;
MapOutcome map_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept;
void unmap_allocation(std::uint64_t allocator, std::uint64_t allocation) noexcept;
std::int32_t flush_allocation(std::uint64_t allocator,
                              std::uint64_t allocation,
                              std::uint64_t offset,
                              std::uint64_t size) noexcept;
std::int32_t invalidate_allocation(std::uint64_t allocator,
                                   std::uint64_t allocation,
                                   std::uint64_t offset,
                                   std::uint64_t size) noexcept;
StatisticsOutcome statistics(std::uint64_t allocator) noexcept;
BudgetOutcome heap_budget(std::uint64_t allocator,
                          std::uint32_t heap_count,
                          std::uint32_t heap_index) noexcept;
DefragBeginOutcome begin_defragmentation(std::uint64_t allocator,
                                         std::uint32_t flags,
                                         std::uint64_t max_bytes_per_pass,
                                         std::uint32_t max_allocations_per_pass);
DefragPassOutcome begin_defragmentation_pass(std::uint64_t allocator,
                                             std::uint64_t context);
DefragMoveOutcome defragmentation_move(std::uint64_t pass, std::uint32_t index) noexcept;
void set_defragmentation_move_operation(std::uint64_t pass,
                                        std::uint32_t index,
                                        std::uint8_t operation) noexcept;
std::int32_t end_defragmentation_pass(std::uint64_t allocator,
                                      std::uint64_t context,
                                      std::uint64_t pass) noexcept;
std::int32_t abort_defragmentation_pass(std::uint64_t allocator,
                                        std::uint64_t context,
                                        std::uint64_t pass) noexcept;
DefragStatsOutcome end_defragmentation(std::uint64_t allocator,
                                       std::uint64_t context) noexcept;

} // namespace vma
} // namespace resonate
