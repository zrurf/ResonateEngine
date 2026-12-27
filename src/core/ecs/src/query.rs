//! Query filters and block-order iteration

use core::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use crate::entity::Entity;
use crate::error::EcsError;
use crate::ids::GroupId;
use crate::storage::Archetype;
use crate::world::World;

/// Query filter over component presence and flat groups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryFilter {
    pub with: Vec<u64>,
    pub without: Vec<u64>,
    pub groups: Vec<GroupId>,
}

impl QueryFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, type_id: u64) -> Self {
        self.with.push(type_id);
        self
    }

    pub fn without(mut self, type_id: u64) -> Self {
        self.without.push(type_id);
        self
    }

    pub fn in_group(mut self, group: GroupId) -> Self {
        self.groups.push(group);
        self
    }

    /// Sort and deduplicate all filter lists.
    pub fn normalized(mut self) -> Self {
        self.with.sort_unstable();
        self.with.dedup();
        self.without.sort_unstable();
        self.without.dedup();
        self.groups.sort_unstable();
        self.groups.dedup();
        self
    }

    pub(crate) fn matches_archetype(&self, key: &[u64]) -> bool {
        self.with
            .iter()
            .all(|type_id| key.binary_search(type_id).is_ok())
            && self
                .without
                .iter()
                .all(|type_id| key.binary_search(type_id).is_err())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct QueryAccess {
    pub reads: Vec<u64>,
    pub writes: Vec<u64>,
    pub relation_types: Vec<u64>,
    pub read_any: bool,
}

impl QueryAccess {
    fn can_read(&self, type_id: u64) -> bool {
        self.read_any
            || self.reads.binary_search(&type_id).is_ok()
            || self.writes.binary_search(&type_id).is_ok()
    }

    fn can_write(&self, type_id: u64) -> bool {
        self.writes.binary_search(&type_id).is_ok()
    }

    fn is_relation(&self, type_id: u64) -> bool {
        self.relation_types.binary_search(&type_id).is_ok()
    }
}

/// One matched entity row; reads/writes are checked against the declared access.
pub struct QueryRow<'a> {
    archetype: *const Archetype,
    block: u32,
    row: u32,
    access: Arc<QueryAccess>,
    _marker: PhantomData<&'a World>,
}

impl fmt::Debug for QueryRow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryRow")
            .field("block", &self.block)
            .field("row", &self.row)
            .finish_non_exhaustive()
    }
}

impl QueryRow<'_> {
    /// Entity stored in this row.
    pub fn entity(&self) -> Entity {
        // SAFETY: the row belongs to a live archetype while the query borrow lives.
        unsafe { (&*self.archetype).entity(self.block, self.row) }
    }

    /// Whether the archetype contains `type_id`.
    pub fn has(&self, type_id: u64) -> bool {
        // SAFETY: archetype pointer valid for the query borrow.
        unsafe { (&*self.archetype).column_index(type_id).is_some() }
    }

    /// Read component bytes for `type_id`.
    pub fn read(&self, type_id: u64) -> Result<&[u8], EcsError> {
        if !self.access.can_read(type_id) {
            return Err(EcsError::UndeclaredRead(type_id));
        }
        // SAFETY: archetype pointer valid for the query borrow.
        let archetype = unsafe { &*self.archetype };
        let column = archetype
            .column_index(type_id)
            .ok_or(EcsError::MissingComponent(type_id))?;
        Ok(archetype.column_slice(self.block, self.row, column))
    }

    /// Write component bytes for `type_id`, marking the component modified.
    ///
    /// The mutable row borrow prevents writing while a slice from
    /// [`QueryRow::read`] is alive, and a context can hold only one query
    /// iterator at a time, so two live queries cannot alias the same row.
    /// Relation components are rejected: their reverse index must be updated
    /// through a command at a commit point.
    ///
    /// Keeping a read slice alive while writing the same row is rejected by
    /// the borrow checker:
    ///
    /// ```compile_fail
    /// fn overwrite_while_borrowed(row: &mut resonate_ecs::QueryRow<'_>) {
    ///     let old = row.read(0).unwrap();
    ///     row.write(0, old).unwrap();
    /// }
    /// ```
    pub fn write(&mut self, type_id: u64, bytes: &[u8]) -> Result<(), EcsError> {
        if !self.access.can_write(type_id) {
            return Err(EcsError::UndeclaredWrite(type_id));
        }
        if self.access.is_relation(type_id) {
            return Err(EcsError::RelationRequiresCommand(type_id));
        }
        // SAFETY: archetype pointer valid for the query borrow.
        let archetype = unsafe { &*self.archetype };
        let column = archetype
            .column_index(type_id)
            .ok_or(EcsError::MissingComponent(type_id))?;
        let expected = archetype.columns[column].size as usize;
        if bytes.len() != expected {
            return Err(EcsError::InvalidComponentSize {
                type_id,
                expected: expected as u32,
                actual: bytes.len(),
            });
        }
        archetype.write_column(self.block, self.row, column, bytes);
        archetype.mark_modified(self.block, self.row, column);
        Ok(())
    }
}

/// Iterator over matching rows in deterministic archetype/block/row order.
pub struct QueryIter<'a> {
    world: *const World,
    filter: QueryFilter,
    access: Arc<QueryAccess>,
    archetype_index: usize,
    block_index: usize,
    row: usize,
    _marker: PhantomData<&'a World>,
}

impl fmt::Debug for QueryIter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryIter")
            .field("filter", &self.filter)
            .field("archetype_index", &self.archetype_index)
            .field("block_index", &self.block_index)
            .field("row", &self.row)
            .finish_non_exhaustive()
    }
}

impl<'a> QueryIter<'a> {
    pub(crate) fn new(world: &'a World, filter: QueryFilter, access: Arc<QueryAccess>) -> Self {
        Self {
            world: world as *const World,
            filter: filter.normalized(),
            access,
            archetype_index: 0,
            block_index: 0,
            row: 0,
            _marker: PhantomData,
        }
    }

    /// # Safety
    ///
    /// `world` must remain valid and structurally unchanged for `'a`, and the
    /// query access must match the concurrent access guarantees of the caller.
    pub(crate) unsafe fn from_raw(
        world: *const World,
        filter: QueryFilter,
        access: Arc<QueryAccess>,
    ) -> Self {
        Self {
            world,
            filter: filter.normalized(),
            access,
            archetype_index: 0,
            block_index: 0,
            row: 0,
            _marker: PhantomData,
        }
    }
}

impl<'a> Iterator for QueryIter<'a> {
    type Item = QueryRow<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.world.is_null() {
            return None;
        }
        // SAFETY: the world pointer remains valid and structurally unchanged for 'a.
        let world = unsafe { &*self.world };
        loop {
            if self.archetype_index >= world.archetypes.len() {
                return None;
            }
            let archetype = &world.archetypes[self.archetype_index];
            if !self.filter.matches_archetype(&archetype.key) {
                self.archetype_index += 1;
                self.block_index = 0;
                self.row = 0;
                continue;
            }
            if self.block_index >= archetype.blocks.len() {
                self.archetype_index += 1;
                self.block_index = 0;
                self.row = 0;
                continue;
            }
            let block = &archetype.blocks[self.block_index];
            if self.row >= block.count {
                self.block_index += 1;
                self.row = 0;
                continue;
            }
            let block_index = self.block_index as u32;
            let row = self.row as u32;
            self.row += 1;
            let groups_match = self
                .filter
                .groups
                .iter()
                .all(|group| archetype.group_contains(block_index, row, *group));
            if groups_match {
                return Some(QueryRow {
                    archetype: archetype as *const Archetype,
                    block: block_index,
                    row,
                    access: Arc::clone(&self.access),
                    _marker: PhantomData,
                });
            }
        }
    }
}
