//! Borrowed block views for native scheduler callbacks

use resonate_schemas::EntityHandle;

use crate::entity::Entity;
use crate::error::EcsError;
use crate::query::QueryFilter;
use crate::storage::Archetype;
use crate::world::World;

/// Pointer to one component column within a storage block.
#[derive(Debug, Clone, Copy)]
pub struct BlockColumn {
    pub type_id: u64,
    pub data: *mut u8,
    pub stride: u32,
    pub element_size: u32,
}

/// Borrowed descriptors for one storage block.
///
/// Pointers are valid only for the duration of the visitor call; structural
/// changes and retaining pointers beyond the call are forbidden.
#[derive(Debug, Clone, Copy)]
pub struct BlockView<'a> {
    pub entities: *const Entity,
    pub entity_count: u32,
    pub columns: &'a [BlockColumn],
}

impl BlockView<'_> {
    /// Entity array reinterpreted for the stable ABI; `Entity` and
    /// `EntityHandle` share the frozen `{ index: u32, generation: u32 }` layout.
    pub fn entities_as_handles(&self) -> *const EntityHandle {
        self.entities.cast()
    }
}

/// Number of blocks and entities visited by one block dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockVisitStats {
    pub blocks: u32,
    pub entities: u32,
}

impl World {
    pub(crate) fn visit_blocks_with_columns(
        &self,
        filter: &QueryFilter,
        column_types: &[u64],
        write_mask: &[bool],
        visitor: &mut dyn FnMut(BlockView<'_>) -> Result<(), String>,
    ) -> Result<BlockVisitStats, EcsError> {
        if write_mask.len() != column_types.len() {
            return Err(EcsError::InvalidLayout(
                "write mask length does not match column list".to_string(),
            ));
        }
        for (index, type_id) in column_types.iter().enumerate() {
            if column_types[..index].contains(type_id) {
                return Err(EcsError::InvalidLayout(format!(
                    "duplicate column 0x{type_id:016x} in block dispatch"
                )));
            }
            if !filter.with.contains(type_id) {
                return Err(EcsError::InvalidLayout(format!(
                    "column 0x{type_id:016x} is not required by the query filter"
                )));
            }
        }

        let mut guard_mask = Vec::with_capacity(column_types.len());
        let mut relation_mask = Vec::with_capacity(column_types.len());
        for (index, type_id) in column_types.iter().enumerate() {
            let is_relation = self.relations.contains_key(type_id);
            let readonly = !write_mask[index];
            // Read-only columns are verified in debug builds; relation columns
            // are always guarded because direct writes would desynchronize the
            // reverse index even in release builds.
            guard_mask.push(readonly && (is_relation || cfg!(debug_assertions)));
            relation_mask.push(is_relation);
        }

        let mut stats = BlockVisitStats::default();
        for archetype in &self.archetypes {
            if !filter.matches_archetype(&archetype.key) {
                continue;
            }
            let mut column_lookup = Vec::with_capacity(column_types.len());
            for type_id in column_types {
                let column = archetype
                    .column_index(*type_id)
                    .ok_or(EcsError::MissingComponent(*type_id))?;
                column_lookup.push(column);
            }
            for block_index in 0..archetype.blocks.len() {
                let count = archetype.blocks[block_index].count;
                if count == 0 {
                    continue;
                }
                if filter.groups.is_empty() {
                    let visited = visit_direct_block(
                        archetype,
                        block_index,
                        column_types,
                        &column_lookup,
                        write_mask,
                        &guard_mask,
                        &relation_mask,
                        visitor,
                    )?;
                    stats.blocks += 1;
                    stats.entities += visited;
                    continue;
                }
                let selected: Vec<usize> = (0..count)
                    .filter(|row| {
                        filter.groups.iter().all(|group| {
                            archetype.group_contains(block_index as u32, *row as u32, *group)
                        })
                    })
                    .collect();
                if selected.is_empty() {
                    continue;
                }
                if selected.len() == count {
                    let visited = visit_direct_block(
                        archetype,
                        block_index,
                        column_types,
                        &column_lookup,
                        write_mask,
                        &guard_mask,
                        &relation_mask,
                        visitor,
                    )?;
                    stats.blocks += 1;
                    stats.entities += visited;
                    continue;
                }
                let visited = visit_gathered_block(
                    archetype,
                    block_index,
                    &selected,
                    column_types,
                    &column_lookup,
                    write_mask,
                    &guard_mask,
                    &relation_mask,
                    visitor,
                )?;
                stats.blocks += 1;
                stats.entities += visited;
            }
        }
        Ok(stats)
    }
}

#[allow(clippy::too_many_arguments)]
fn snapshot_direct_column(archetype: &Archetype, block_index: usize, column: usize) -> Vec<u8> {
    let info = &archetype.columns[column];
    let count = archetype.blocks[block_index].count;
    let size = info.size as usize;
    if size == 0 || count == 0 {
        return Vec::new();
    }
    let block = &archetype.blocks[block_index];
    let offset = archetype.block_layout.column_offsets[column];
    // SAFETY: column offset and count*size stay inside the block allocation.
    let data = unsafe { block.ptr.as_ptr().add(offset) };
    unsafe { std::slice::from_raw_parts(data, count * size) }.to_vec()
}

fn restore_direct_column(
    archetype: &Archetype,
    block_index: usize,
    column: usize,
    snapshot: &[u8],
) {
    if snapshot.is_empty() {
        return;
    }
    let block = &archetype.blocks[block_index];
    let offset = archetype.block_layout.column_offsets[column];
    // SAFETY: snapshot length matches the block column contents.
    let data = unsafe { block.ptr.as_ptr().add(offset) };
    unsafe {
        std::ptr::copy_nonoverlapping(snapshot.as_ptr(), data, snapshot.len());
    }
}

fn readonly_violation(type_id: u64, is_relation: bool) -> EcsError {
    if is_relation {
        EcsError::RelationRequiresCommand(type_id)
    } else {
        EcsError::BlockVisitorFailed(format!(
            "read-only column 0x{type_id:016x} was modified by a block visitor"
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_direct_block(
    archetype: &Archetype,
    block_index: usize,
    column_types: &[u64],
    column_lookup: &[usize],
    write_mask: &[bool],
    guard_mask: &[bool],
    relation_mask: &[bool],
    visitor: &mut dyn FnMut(BlockView<'_>) -> Result<(), String>,
) -> Result<u32, EcsError> {
    let block = &archetype.blocks[block_index];
    let entity_offset = archetype.block_layout.entity_offset;
    // SAFETY: offset stays inside the block allocation.
    let entities = unsafe { block.ptr.as_ptr().add(entity_offset).cast::<Entity>() };
    let mut columns = Vec::with_capacity(column_types.len());
    for (type_id, column) in column_types.iter().zip(column_lookup.iter().copied()) {
        let info = &archetype.columns[column];
        let offset = archetype.block_layout.column_offsets[column];
        // SAFETY: column offset stays inside the block allocation.
        let data = unsafe { block.ptr.as_ptr().add(offset) };
        columns.push(BlockColumn {
            type_id: *type_id,
            data,
            stride: info.size,
            element_size: info.size,
        });
    }
    let snapshots: Vec<Option<Vec<u8>>> = column_lookup
        .iter()
        .enumerate()
        .map(|(index, column)| {
            guard_mask[index].then(|| snapshot_direct_column(archetype, block_index, *column))
        })
        .collect();
    let view = BlockView {
        entities,
        entity_count: block.count as u32,
        columns: &columns,
    };
    let result = visitor(view);
    // Restore any read-only columns the visitor tried to mutate. Relation
    // columns are always checked; other read-only columns are checked in debug.
    for (index, column) in column_lookup.iter().copied().enumerate() {
        let Some(snapshot) = snapshots[index].as_ref() else {
            continue;
        };
        let current = snapshot_direct_column(archetype, block_index, column);
        if current != *snapshot {
            restore_direct_column(archetype, block_index, column, snapshot);
            if relation_mask[index] {
                return Err(readonly_violation(column_types[index], true));
            }
            if result.is_ok() {
                return Err(readonly_violation(column_types[index], false));
            }
        }
    }
    if let Err(message) = result {
        // Direct block views borrow the real column storage. Writes made before
        // the error may partially persist, but the failed block is not marked
        // modified and is not retried automatically.
        return Err(EcsError::BlockVisitorFailed(message));
    }
    for (index, column) in column_lookup.iter().copied().enumerate() {
        if write_mask[index] {
            for row in 0..block.count {
                archetype.mark_modified(block_index as u32, row as u32, column);
            }
        }
    }
    Ok(block.count as u32)
}

#[allow(clippy::too_many_arguments)]
fn visit_gathered_block(
    archetype: &Archetype,
    block_index: usize,
    selected: &[usize],
    column_types: &[u64],
    column_lookup: &[usize],
    write_mask: &[bool],
    guard_mask: &[bool],
    relation_mask: &[bool],
    visitor: &mut dyn FnMut(BlockView<'_>) -> Result<(), String>,
) -> Result<u32, EcsError> {
    let count = selected.len();
    let entities: Vec<Entity> = selected
        .iter()
        .map(|row| archetype.entity(block_index as u32, *row as u32))
        .collect();
    let mut buffers: Vec<Vec<u8>> = Vec::with_capacity(column_lookup.len());
    for column in column_lookup.iter().copied() {
        let size = archetype.columns[column].size as usize;
        let mut buffer = vec![0u8; count * size];
        if size > 0 {
            for (index, row) in selected.iter().enumerate() {
                let bytes = archetype.column_slice(block_index as u32, *row as u32, column);
                buffer[index * size..(index + 1) * size].copy_from_slice(bytes);
            }
        }
        buffers.push(buffer);
    }
    let mut columns = Vec::with_capacity(column_types.len());
    for (index, column) in column_lookup.iter().copied().enumerate() {
        let size = archetype.columns[column].size;
        columns.push(BlockColumn {
            type_id: column_types[index],
            data: buffers[index].as_mut_ptr(),
            stride: size,
            element_size: size,
        });
    }
    let snapshots: Vec<Option<Vec<u8>>> = (0..column_lookup.len())
        .map(|index| guard_mask[index].then(|| buffers[index].clone()))
        .collect();
    let view = BlockView {
        entities: entities.as_ptr(),
        entity_count: count as u32,
        columns: &columns,
    };
    let result = visitor(view);
    for (index, snapshot) in snapshots.iter().enumerate() {
        let Some(snapshot) = snapshot.as_ref() else {
            continue;
        };
        if *snapshot != buffers[index] {
            return Err(readonly_violation(
                column_types[index],
                relation_mask[index],
            ));
        }
    }
    if let Err(message) = result {
        // Gathered views stage writes in temporary buffers; discard them when
        // the visitor fails instead of publishing a partial block.
        return Err(EcsError::BlockVisitorFailed(message));
    }
    for (index, column) in column_lookup.iter().copied().enumerate() {
        if !write_mask[index] {
            continue;
        }
        let size = archetype.columns[column].size as usize;
        for (out_index, row) in selected.iter().enumerate() {
            let bytes = if size == 0 {
                &[][..]
            } else {
                &buffers[index][out_index * size..(out_index + 1) * size]
            };
            archetype.write_column(block_index as u32, *row as u32, column, bytes);
            archetype.mark_modified(block_index as u32, *row as u32, column);
        }
    }
    Ok(count as u32)
}
