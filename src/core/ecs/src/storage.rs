//! Archetype and block storage
//!
//! Entities in an archetype share a sorted component set. Rows live in blocks
//! of roughly 16 KiB with Struct-of-Arrays columns aligned to each component's
//! natural alignment. Block storage is allocated from a memory domain.

use core::alloc::Layout;
use core::mem::{align_of, size_of};
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::BTreeMap;
use std::fmt;

use resonate_memory::MemoryDomain;

use crate::entity::Entity;
use crate::error::EcsError;
use crate::ids::GroupId;

pub(crate) const BLOCK_TARGET_BYTES: usize = 16 * 1024;
const MAX_ENTITIES_PER_BLOCK: usize = 1024;
const MAX_COLUMNS: usize = 64;

/// Layout and identity of one component column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColumnInfo {
    pub type_id: u64,
    pub size: u32,
    pub align: u32,
}

/// Offsets inside one block allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockLayout {
    pub size: usize,
    pub align: usize,
    pub entity_offset: usize,
    pub modified_offset: usize,
    pub column_offsets: Vec<usize>,
    pub capacity: usize,
}

/// One allocated block of storage rows.
pub(crate) struct Block {
    pub ptr: NonNull<u8>,
    pub layout: Layout,
    pub capacity: usize,
    pub count: usize,
    pub group_masks: BTreeMap<GroupId, Vec<u64>>,
}

impl fmt::Debug for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Block")
            .field("capacity", &self.capacity)
            .field("count", &self.count)
            .field("bytes", &self.layout.size())
            .finish_non_exhaustive()
    }
}

/// Storage for entities sharing one sorted component set.
pub(crate) struct Archetype {
    pub key: Vec<u64>,
    pub columns: Vec<ColumnInfo>,
    pub block_layout: BlockLayout,
    pub blocks: Vec<Block>,
    pub entity_count: usize,
    domain: MemoryDomain,
}

impl fmt::Debug for Archetype {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archetype")
            .field("key", &self.key)
            .field("columns", &self.columns)
            .field("blocks", &self.blocks.len())
            .field("entity_count", &self.entity_count)
            .finish_non_exhaustive()
    }
}

fn align_up(value: usize, align: usize) -> Result<usize, EcsError> {
    if align == 0 || !align.is_power_of_two() {
        return Err(EcsError::InvalidLayout(format!(
            "alignment {align} is not a power of two"
        )));
    }
    value
        .checked_add(align - 1)
        .map(|v| v & !(align - 1))
        .ok_or_else(|| EcsError::InvalidLayout("layout offset overflow".to_string()))
}

fn compute_block_layout(columns: &[ColumnInfo], capacity: usize) -> Result<BlockLayout, EcsError> {
    let mut offset = 0usize;
    let entity_offset = align_up(offset, align_of::<Entity>())?;
    offset = entity_offset
        .checked_add(size_of::<Entity>() * capacity)
        .ok_or_else(|| EcsError::InvalidLayout("entity array overflow".to_string()))?;
    let modified_offset = align_up(offset, align_of::<u64>())?;
    offset = modified_offset
        .checked_add(size_of::<u64>() * capacity)
        .ok_or_else(|| EcsError::InvalidLayout("modified array overflow".to_string()))?;
    let mut column_offsets = Vec::with_capacity(columns.len());
    for column in columns {
        let align = (column.align as usize).max(1);
        let column_offset = align_up(offset, align)?;
        let bytes = (column.size as usize)
            .checked_mul(capacity)
            .ok_or_else(|| EcsError::InvalidLayout("column size overflow".to_string()))?;
        offset = column_offset
            .checked_add(bytes)
            .ok_or_else(|| EcsError::InvalidLayout("block size overflow".to_string()))?;
        column_offsets.push(column_offset);
    }
    let max_align = columns
        .iter()
        .map(|column| (column.align as usize).max(1))
        .max()
        .unwrap_or(1);
    let align = align_of::<u64>().max(max_align);
    let size = align_up(offset, align)?;
    Ok(BlockLayout {
        size,
        align,
        entity_offset,
        modified_offset,
        column_offsets,
        capacity,
    })
}

fn choose_capacity(columns: &[ColumnInfo]) -> Result<(usize, BlockLayout), EcsError> {
    if columns.len() > MAX_COLUMNS {
        return Err(EcsError::TooManyComponents(columns.len()));
    }
    let row_bytes: usize = size_of::<Entity>()
        + size_of::<u64>()
        + columns
            .iter()
            .map(|column| column.size as usize)
            .sum::<usize>();
    let mut capacity = BLOCK_TARGET_BYTES
        .checked_div(row_bytes.max(1))
        .unwrap_or(1)
        .clamp(1, MAX_ENTITIES_PER_BLOCK);
    loop {
        let layout = compute_block_layout(columns, capacity)?;
        if layout.size <= BLOCK_TARGET_BYTES || capacity == 1 {
            return Ok((capacity, layout));
        }
        capacity -= 1;
    }
}

impl Archetype {
    pub(crate) fn new(
        key: Vec<u64>,
        columns: Vec<ColumnInfo>,
        domain: MemoryDomain,
    ) -> Result<Self, EcsError> {
        let (_capacity, block_layout) = choose_capacity(&columns)?;
        Ok(Self {
            key,
            columns,
            block_layout,
            blocks: Vec::new(),
            entity_count: 0,
            domain,
        })
    }

    pub(crate) fn column_index(&self, type_id: u64) -> Option<usize> {
        self.columns
            .binary_search_by_key(&type_id, |column| column.type_id)
            .ok()
    }

    fn block(&self, block: u32) -> &Block {
        &self.blocks[block as usize]
    }

    fn entity_ptr(&self, block: u32, row: u32) -> *mut Entity {
        let offset = self.block_layout.entity_offset + row as usize * size_of::<Entity>();
        // SAFETY: offset stays inside the block allocation for valid rows.
        unsafe { self.block(block).ptr.as_ptr().add(offset).cast::<Entity>() }
    }

    fn modified_ptr(&self, block: u32, row: u32) -> *mut AtomicU64 {
        let offset = self.block_layout.modified_offset + row as usize * size_of::<u64>();
        // SAFETY: offset stays inside the block allocation and is 8-byte aligned.
        unsafe {
            self.block(block)
                .ptr
                .as_ptr()
                .add(offset)
                .cast::<AtomicU64>()
        }
    }

    fn column_ptr(&self, block: u32, row: u32, column: usize) -> *mut u8 {
        let info = &self.columns[column];
        let base = self.block_layout.column_offsets[column];
        let offset = base + row as usize * info.size as usize;
        // SAFETY: offset stays inside the block allocation for valid rows and columns.
        unsafe { self.block(block).ptr.as_ptr().add(offset) }
    }

    /// Read the entity handle stored at `row`.
    pub(crate) fn entity(&self, block: u32, row: u32) -> Entity {
        // SAFETY: row is valid within a live block.
        unsafe { ptr::read(self.entity_ptr(block, row)) }
    }

    /// Write the entity handle stored at `row`.
    pub(crate) fn set_entity(&self, block: u32, row: u32, entity: Entity) {
        // SAFETY: row is valid within a live block and structural access is single-threaded.
        unsafe { ptr::write(self.entity_ptr(block, row), entity) };
    }

    /// Borrow the bytes of a component at `(block, row)`.
    pub(crate) fn column_slice(&self, block: u32, row: u32, column: usize) -> &[u8] {
        let size = self.columns[column].size as usize;
        let ptr = self.column_ptr(block, row, column);
        // SAFETY: the column region is valid for `size` bytes while the world is
        // borrowed and no structural change occurs.
        unsafe { std::slice::from_raw_parts(ptr, size) }
    }

    /// Copy `bytes` into a component column.
    ///
    /// # Safety
    ///
    /// Callers (or the schedule) must guarantee no other thread accesses the
    /// same component column of the same entity concurrently. `bytes.len()`
    /// must equal the column size.
    pub(crate) fn write_column(&self, block: u32, row: u32, column: usize, bytes: &[u8]) {
        let size = self.columns[column].size as usize;
        debug_assert_eq!(bytes.len(), size);
        if size > 0 {
            let ptr = self.column_ptr(block, row, column);
            // SAFETY: the destination is valid for `size` bytes. `copy` keeps
            // the write sound even if a source slice overlaps the destination.
            unsafe { ptr::copy(bytes.as_ptr(), ptr, size) };
        }
    }

    /// Set the modified bit for one column of a row.
    pub(crate) fn mark_modified(&self, block: u32, row: u32, column: usize) {
        debug_assert!(column < 64);
        let atom = self.modified_ptr(block, row);
        // SAFETY: the modified word is initialized as AtomicU64 and aligned.
        unsafe { (&*atom).fetch_or(1u64 << column, Ordering::SeqCst) };
    }

    pub(crate) fn modified_bits(&self, block: u32, row: u32) -> u64 {
        let atom = self.modified_ptr(block, row);
        // SAFETY: the modified word is initialized as AtomicU64 and aligned.
        unsafe { (&*atom).load(Ordering::SeqCst) }
    }

    pub(crate) fn take_modified_bits(&self, block: u32, row: u32) -> u64 {
        let atom = self.modified_ptr(block, row);
        // SAFETY: the modified word is initialized as AtomicU64 and aligned.
        unsafe { (&*atom).swap(0, Ordering::SeqCst) }
    }

    fn set_modified_bits(&self, block: u32, row: u32, bits: u64) {
        let atom = self.modified_ptr(block, row);
        // SAFETY: the modified word is initialized as AtomicU64 and aligned.
        unsafe { (&*atom).store(bits, Ordering::SeqCst) };
    }

    /// Allocate a fresh zeroed row; returns `(block, row)`.
    pub(crate) fn allocate_row(&mut self) -> Result<(u32, u32), EcsError> {
        let block_index = if let Some(last) = self.blocks.last()
            && last.count < last.capacity
        {
            self.blocks.len() - 1
        } else {
            let layout = Layout::from_size_align(self.block_layout.size, self.block_layout.align)
                .map_err(|error| EcsError::InvalidLayout(error.to_string()))?;
            let ptr = self
                .domain
                .alloc_zeroed(layout, Some("memory.ecs.block"))
                .map_err(|error| EcsError::StorageAllocation(error.to_string()))?;
            self.blocks.push(Block {
                ptr,
                layout,
                capacity: self.block_layout.capacity,
                count: 0,
                group_masks: BTreeMap::new(),
            });
            self.blocks.len() - 1
        };
        let row = self.blocks[block_index].count;
        self.blocks[block_index].count += 1;
        self.entity_count += 1;
        self.set_entity(block_index as u32, row as u32, Entity::INVALID);
        self.set_modified_bits(block_index as u32, row as u32, 0);
        for column in 0..self.columns.len() {
            let size = self.columns[column].size as usize;
            if size > 0 {
                let ptr = self.column_ptr(block_index as u32, row as u32, column);
                // SAFETY: destination is valid for `size` bytes.
                unsafe { ptr::write_bytes(ptr, 0, size) };
            }
        }
        self.clear_row_group_bits(block_index, row);
        Ok((block_index as u32, row as u32))
    }

    fn clear_row_group_bits(&mut self, block: usize, row: usize) {
        let word = row / 64;
        let mask = !(1u64 << (row % 64));
        for bits in self.blocks[block].group_masks.values_mut() {
            if word < bits.len() {
                bits[word] &= mask;
            }
        }
    }

    /// Remove a row by swapping the last row into its position.
    ///
    /// Returns the moved entity and its new row when a swap occurred.
    pub(crate) fn remove_row(&mut self, block_index: u32, row: u32) -> Option<(Entity, u32)> {
        let block = block_index as usize;
        let last_row = self.blocks[block].count - 1;
        let row_usize = row as usize;
        let moved = if row_usize != last_row {
            let moved = self.entity(block_index, last_row as u32);
            self.copy_row_within(block_index, last_row as u32, row);
            Some((moved, row))
        } else {
            None
        };
        self.blocks[block].count = last_row;
        self.clear_row_group_bits(block, last_row);
        self.set_modified_bits(block_index, last_row as u32, 0);
        self.set_entity(block_index, last_row as u32, Entity::INVALID);
        self.entity_count -= 1;
        moved
    }

    fn copy_row_within(&mut self, block_index: u32, src_row: u32, dst_row: u32) {
        let entity = self.entity(block_index, src_row);
        self.set_entity(block_index, dst_row, entity);
        for column in 0..self.columns.len() {
            let size = self.columns[column].size as usize;
            if size > 0 {
                let src = self.column_ptr(block_index, src_row, column);
                let dst = self.column_ptr(block_index, dst_row, column);
                // SAFETY: source and destination rows are distinct and in bounds.
                unsafe { ptr::copy_nonoverlapping(src, dst, size) };
            }
        }
        let bits = self.modified_bits(block_index, src_row);
        self.set_modified_bits(block_index, dst_row, bits);
        self.set_modified_bits(block_index, src_row, 0);
        let block = block_index as usize;
        let src_word = src_row as usize / 64;
        let src_bit = 1u64 << (src_row as usize % 64);
        let dst_word = dst_row as usize / 64;
        let dst_bit = 1u64 << (dst_row as usize % 64);
        for bits in self.blocks[block].group_masks.values_mut() {
            let present = bits
                .get(src_word)
                .is_some_and(|word| (*word & src_bit) != 0);
            if dst_word >= bits.len() {
                bits.resize(dst_word + 1, 0);
            }
            if present {
                bits[dst_word] |= dst_bit;
            } else {
                bits[dst_word] &= !dst_bit;
            }
        }
        let _ = src_bit;
    }

    pub(crate) fn group_contains(&self, block: u32, row: u32, group: GroupId) -> bool {
        let word = row as usize / 64;
        let bit = 1u64 << (row as usize % 64);
        self.blocks[block as usize]
            .group_masks
            .get(&group)
            .and_then(|bits| bits.get(word))
            .is_some_and(|value| (*value & bit) != 0)
    }

    pub(crate) fn groups_of(&self, block: u32, row: u32) -> Vec<GroupId> {
        let word = row as usize / 64;
        let bit = 1u64 << (row as usize % 64);
        self.blocks[block as usize]
            .group_masks
            .iter()
            .filter_map(|(group, bits)| {
                bits.get(word)
                    .is_some_and(|value| (*value & bit) != 0)
                    .then_some(*group)
            })
            .collect()
    }

    pub(crate) fn set_group(&mut self, block: u32, row: u32, group: GroupId, present: bool) {
        let capacity = self.blocks[block as usize].capacity;
        let words = capacity.div_ceil(64);
        let bits = self.blocks[block as usize]
            .group_masks
            .entry(group)
            .or_insert_with(|| vec![0; words]);
        if bits.len() < words {
            bits.resize(words, 0);
        }
        let word = row as usize / 64;
        let mask = 1u64 << (row as usize % 64);
        if present {
            bits[word] |= mask;
        } else {
            bits[word] &= !mask;
        }
    }

    pub(crate) fn set_groups_for_row(&mut self, block: u32, row: u32, groups: &[GroupId]) {
        for group in groups {
            self.set_group(block, row, *group, true);
        }
    }

    /// Collect all live entity handles currently carrying `group`.
    pub(crate) fn entities_in_group(&self, group: GroupId) -> Vec<Entity> {
        let mut entities = Vec::new();
        for block_index in 0..self.blocks.len() {
            let count = self.blocks[block_index].count;
            for row in 0..count {
                if self.group_contains(block_index as u32, row as u32, group) {
                    entities.push(self.entity(block_index as u32, row as u32));
                }
            }
        }
        entities
    }

    /// Drop all per-block membership masks for a destroyed group.
    pub(crate) fn clear_group(&mut self, group: GroupId) {
        for block in &mut self.blocks {
            block.group_masks.remove(&group);
        }
    }
}

impl Drop for Archetype {
    fn drop(&mut self) {
        for block in self.blocks.drain(..) {
            // SAFETY: each block was allocated from this domain with its layout.
            unsafe {
                self.domain.dealloc(block.ptr, block.layout);
            }
        }
    }
}
