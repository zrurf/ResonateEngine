//! ECS World: entities, archetype storage, commands, resources, groups, relations

use core::alloc::Layout;
use core::fmt;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, Ordering};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use resonate_memory::{DomainConfig, MemoryDomain};
use resonate_schemas::{ComponentType, RegistryError, SchemaRegistry, TypeLayout};

use crate::change::{ChangeSet, ComponentChange, GroupMembershipChange, RemovedComponent};
use crate::command::{Command, CommandBuffer, ComponentValue};
use crate::entity::{Entity, EntityLocation, EntitySlot};
use crate::error::{CommandError, EcsError};
use crate::ids::{
    GROUP_PLACEHOLDER_BIT, GroupId, SystemId, group_is_placeholder, group_placeholder_slot,
};
use crate::query::{QueryAccess, QueryFilter, QueryIter};
use crate::schedule::{Phase, SchedulePlan, SystemEntry};
use crate::storage::{Archetype, ColumnInfo};

/// Resource descriptor used by the independent AoS resource table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceDesc {
    pub type_id: u64,
    pub qualified_name: String,
    pub version: u32,
    pub layout: TypeLayout,
}

/// Relation component descriptor: type id plus byte offset of the target Entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelationDesc {
    pub type_id: u64,
    pub target_offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupInfo {
    name: String,
}

/// Zero-initialized resource storage honoring the schema layout alignment.
pub(crate) struct AlignedBytes {
    ptr: NonNull<u8>,
    layout: Layout,
    len: usize,
}

impl AlignedBytes {
    pub(crate) fn zeroed(size: usize, align: usize) -> Result<Self, EcsError> {
        if align == 0 || !align.is_power_of_two() {
            return Err(EcsError::InvalidLayout(format!(
                "alignment {align} is not a power of two"
            )));
        }
        let layout = Layout::from_size_align(size, align)
            .map_err(|error| EcsError::InvalidLayout(error.to_string()))?;
        let ptr = if size == 0 {
            NonNull::new(align as *mut u8)
                .expect("power-of-two alignment produces a non-null dangling pointer")
        } else {
            // SAFETY: layout has non-zero size; alloc_zeroed returns null on failure.
            let raw = unsafe { std::alloc::alloc_zeroed(layout) };
            NonNull::new(raw).ok_or_else(|| {
                EcsError::StorageAllocation("resource allocation failed".to_string())
            })?
        };
        Ok(Self {
            ptr,
            layout,
            len: size,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: the region is valid for `len` bytes and lives as long as self.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub(crate) fn as_mut_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub(crate) fn copy_from_slice(&mut self, bytes: &[u8]) {
        debug_assert_eq!(bytes.len(), self.len);
        if self.len > 0 {
            // SAFETY: bytes is valid for len bytes and does not overlap storage.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.as_ptr(), self.len);
            }
        }
    }
}

impl Drop for AlignedBytes {
    fn drop(&mut self) {
        if self.len > 0 {
            // SAFETY: allocated with this exact layout in `zeroed`.
            unsafe { std::alloc::dealloc(self.ptr.as_ptr(), self.layout) };
        }
    }
}

impl fmt::Debug for AlignedBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlignedBytes")
            .field("len", &self.len)
            .field("align", &self.layout.align())
            .finish()
    }
}

// SAFETY: resource bytes are only mutated under World borrow rules or the
// scheduler's declared-access conflict checks.
unsafe impl Send for AlignedBytes {}
unsafe impl Sync for AlignedBytes {}

pub(crate) struct ResourceEntry {
    pub bytes: AlignedBytes,
    pub modified: AtomicBool,
}

impl fmt::Debug for ResourceEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceEntry")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Result of a commit point.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitResult {
    pub changes: ChangeSet,
    pub spawned: Vec<Entity>,
    pub errors: Vec<CommandError>,
    pub(crate) group_placeholders: Vec<Vec<Option<GroupId>>>,
}

impl CommitResult {
    /// Resolve a group placeholder against the first committed buffer.
    ///
    /// Non-placeholder identifiers resolve to themselves. Use
    /// [`CommitResult::resolve_group_in_buffer`] when several buffers were
    /// committed together and placeholders must be attributed to one buffer.
    pub fn resolve_group(&self, group: GroupId) -> Option<GroupId> {
        self.resolve_group_in_buffer(0, group)
    }

    /// Resolve a group placeholder against the buffer at `buffer_index`.
    pub fn resolve_group_in_buffer(&self, buffer_index: usize, group: GroupId) -> Option<GroupId> {
        if !group_is_placeholder(group) {
            return Some(group);
        }
        self.group_placeholders
            .get(buffer_index)?
            .get(group_placeholder_slot(group) as usize)
            .copied()
            .flatten()
    }
}

/// The ECS world: the single state container for entities, components,
/// resources, groups, relations, and systems.
pub struct World {
    pub(crate) domain: MemoryDomain,
    pub(crate) registry: SchemaRegistry,
    pub(crate) slots: Vec<EntitySlot>,
    pub(crate) free_indices: Vec<u32>,
    pub(crate) archetypes: Vec<Archetype>,
    pub(crate) archetype_index: BTreeMap<Vec<u64>, u32>,
    pub(crate) resources: BTreeMap<u64, ResourceEntry>,
    pub(crate) resource_descs: BTreeMap<u64, ResourceDesc>,
    pub(crate) groups: BTreeMap<GroupId, GroupInfo>,
    next_group_id: GroupId,
    pub(crate) relations: BTreeMap<u64, RelationDesc>,
    pub(crate) reverse_relations: BTreeMap<(u64, Entity), BTreeSet<Entity>>,
    pub(crate) systems: BTreeMap<SystemId, SystemEntry>,
    pub(crate) schedule_cache: BTreeMap<Phase, Arc<SchedulePlan>>,
    alive_entities: usize,
}

impl fmt::Debug for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("World")
            .field("alive_entities", &self.alive_entities)
            .field("archetypes", &self.archetypes.len())
            .field("resources", &self.resources.len())
            .field("groups", &self.groups.len())
            .field("systems", &self.systems.len())
            .finish_non_exhaustive()
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// Create a world using the default memory backend.
    pub fn new() -> Self {
        let domain = MemoryDomain::new_default(DomainConfig::new("ecs.world"))
            .expect("failed to create ECS memory domain");
        Self::with_domain(domain)
    }

    /// Create a world backed by an explicit memory domain.
    pub fn with_domain(domain: MemoryDomain) -> Self {
        Self {
            domain,
            registry: SchemaRegistry::new(),
            slots: Vec::new(),
            free_indices: Vec::new(),
            archetypes: Vec::new(),
            archetype_index: BTreeMap::new(),
            resources: BTreeMap::new(),
            resource_descs: BTreeMap::new(),
            groups: BTreeMap::new(),
            next_group_id: 1,
            relations: BTreeMap::new(),
            reverse_relations: BTreeMap::new(),
            systems: BTreeMap::new(),
            schedule_cache: BTreeMap::new(),
            alive_entities: 0,
        }
    }

    /// Access the component schema registry.
    pub fn schema_registry(&self) -> &SchemaRegistry {
        &self.registry
    }

    /// Register a component descriptor.
    pub fn register_component(&mut self, component: ComponentType) -> Result<(), RegistryError> {
        self.registry.register_component(component)
    }

    /// Register all components of a compiled schema module.
    pub fn register_module(
        &mut self,
        module: &resonate_schemas::CompiledModule,
    ) -> Result<(), RegistryError> {
        self.registry.register_module(module)
    }

    /// Register a resource descriptor with zero-initialized storage.
    pub fn register_resource(&mut self, desc: ResourceDesc) -> Result<(), EcsError> {
        if self.resource_descs.contains_key(&desc.type_id) {
            return Err(EcsError::ResourceAlreadyRegistered(desc.type_id));
        }
        if desc.layout.align == 0 || !desc.layout.align.is_power_of_two() {
            return Err(EcsError::InvalidLayout(format!(
                "resource '{}' has invalid align {}",
                desc.qualified_name, desc.layout.align
            )));
        }
        let bytes = AlignedBytes::zeroed(desc.layout.size as usize, desc.layout.align as usize)?;
        self.resources.insert(
            desc.type_id,
            ResourceEntry {
                bytes,
                modified: AtomicBool::new(false),
            },
        );
        self.resource_descs.insert(desc.type_id, desc);
        Ok(())
    }

    /// Resource descriptor lookup.
    pub fn resource_desc(&self, type_id: u64) -> Option<&ResourceDesc> {
        self.resource_descs.get(&type_id)
    }

    /// Read resource bytes.
    pub fn resource_bytes(&self, type_id: u64) -> Option<&[u8]> {
        self.resources
            .get(&type_id)
            .map(|entry| entry.bytes.as_slice())
    }

    /// Write resource bytes directly (marks the resource modified).
    pub fn set_resource_bytes(&mut self, type_id: u64, bytes: &[u8]) -> Result<(), EcsError> {
        let Some(entry) = self.resources.get_mut(&type_id) else {
            return Err(EcsError::ResourceNotRegistered(type_id));
        };
        if entry.bytes.len() != bytes.len() {
            return Err(EcsError::InvalidComponentSize {
                type_id,
                expected: entry.bytes.len() as u32,
                actual: bytes.len(),
            });
        }
        entry.bytes.copy_from_slice(bytes);
        entry.modified.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Write resource bytes through shared access (used by systems).
    pub(crate) fn write_resource_shared(&self, type_id: u64, bytes: &[u8]) -> Result<(), EcsError> {
        let Some(entry) = self.resources.get(&type_id) else {
            return Err(EcsError::MissingResource(type_id));
        };
        if entry.bytes.len() != bytes.len() {
            return Err(EcsError::InvalidComponentSize {
                type_id,
                expected: entry.bytes.len() as u32,
                actual: bytes.len(),
            });
        }
        // SAFETY: the scheduler prevents concurrent conflicting resource access;
        // the aligned allocation is not resized during a phase.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), entry.bytes.as_mut_ptr(), bytes.len());
        }
        entry.modified.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Create a flat group with a deterministic identifier.
    pub fn create_group(&mut self, name: impl Into<String>) -> GroupId {
        assert!(
            self.next_group_id < GROUP_PLACEHOLDER_BIT,
            "group identifier space exhausted"
        );
        let id = self.next_group_id;
        self.next_group_id += 1;
        self.groups.insert(id, GroupInfo { name: name.into() });
        id
    }

    /// Look up a group by name.
    pub fn group_by_name(&self, name: &str) -> Option<GroupId> {
        self.groups
            .iter()
            .find(|(_, info)| info.name == name)
            .map(|(id, _)| *id)
    }

    /// Name of a live group.
    pub fn group_name(&self, group: GroupId) -> Option<&str> {
        self.groups.get(&group).map(|info| info.name.as_str())
    }

    /// Destroy a group immediately and clear membership masks on all entities.
    pub fn destroy_group(&mut self, group: GroupId) -> Result<(), EcsError> {
        if !self.groups.contains_key(&group) {
            return Err(EcsError::UnknownGroup(group));
        }
        for archetype in &mut self.archetypes {
            archetype.clear_group(group);
        }
        self.groups.remove(&group);
        Ok(())
    }

    /// Register an entity reference component as a relation.
    pub fn register_relation(&mut self, type_id: u64, target_offset: u32) -> Result<(), EcsError> {
        let Some(component) = self.registry.component(type_id) else {
            return Err(EcsError::UnknownComponent(type_id));
        };
        if !target_offset.is_multiple_of(4)
            || target_offset as u64 + 8 > component.layout.size as u64
        {
            return Err(EcsError::InvalidRelationLayout(type_id));
        }
        self.relations.insert(
            type_id,
            RelationDesc {
                type_id,
                target_offset,
            },
        );
        Ok(())
    }

    /// Number of live entities.
    pub fn entity_count(&self) -> usize {
        self.alive_entities
    }

    /// Whether the handle refers to a live entity.
    pub fn is_alive(&self, entity: Entity) -> bool {
        self.slots
            .get(entity.index() as usize)
            .is_some_and(|slot| slot.alive && slot.generation == entity.generation())
    }

    /// Component types on an entity in sorted TypeId order.
    pub fn component_types(&self, entity: Entity) -> Option<Vec<u64>> {
        let location = self.entity_location(entity)?;
        Some(self.archetypes[location.archetype as usize].key.clone())
    }

    /// Groups the entity belongs to.
    pub fn entity_groups(&self, entity: Entity) -> Option<Vec<GroupId>> {
        let location = self.entity_location(entity)?;
        Some(self.archetypes[location.archetype as usize].groups_of(location.block, location.row))
    }

    /// Read-only component bytes for a live entity.
    pub fn component_bytes(&self, entity: Entity, type_id: u64) -> Option<&[u8]> {
        let location = self.entity_location(entity)?;
        let archetype = &self.archetypes[location.archetype as usize];
        let column = archetype.column_index(type_id)?;
        Some(archetype.column_slice(location.block, location.row, column))
    }

    /// Write component bytes through shared access (used by systems).
    pub(crate) fn write_component_shared(
        &self,
        entity: Entity,
        type_id: u64,
        bytes: &[u8],
    ) -> Result<(), EcsError> {
        if self.registry.component(type_id).is_none() {
            return Err(EcsError::UnknownComponent(type_id));
        }
        if self.relations.contains_key(&type_id) {
            return Err(EcsError::RelationRequiresCommand(type_id));
        }
        let Some(location) = self.entity_location(entity) else {
            return Err(EcsError::StaleEntity(entity));
        };
        let archetype = &self.archetypes[location.archetype as usize];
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
        archetype.write_column(location.block, location.row, column, bytes);
        archetype.mark_modified(location.block, location.row, column);
        Ok(())
    }

    /// Direct read-only query over all matching rows.
    pub fn query(&self, filter: &QueryFilter) -> QueryIter<'_> {
        let relation_types = self.relations.keys().copied().collect();
        let access = Arc::new(QueryAccess {
            reads: Vec::new(),
            writes: Vec::new(),
            relation_types,
            read_any: true,
        });
        QueryIter::new(self, filter.clone(), access)
    }

    /// Collect matching entities in deterministic block order.
    pub fn query_entities(&self, filter: &QueryFilter) -> Vec<Entity> {
        self.query(filter).map(|row| row.entity()).collect()
    }

    /// Sources of `relation_type` pointing at `target`, sorted by entity order.
    pub fn relations_of(&self, relation_type: u64, target: Entity) -> Vec<Entity> {
        self.reverse_relations
            .get(&(relation_type, target))
            .map(|sources| sources.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Target entity of a relation component on `entity`.
    pub fn relation_target(&self, entity: Entity, relation_type: u64) -> Option<Entity> {
        let relation = self.relations.get(&relation_type)?;
        let bytes = self.component_bytes(entity, relation_type)?;
        Some(relation_target_from_bytes(bytes, relation.target_offset))
    }

    fn entity_location(&self, entity: Entity) -> Option<EntityLocation> {
        let slot = self.slots.get(entity.index() as usize)?;
        if !slot.alive || slot.generation != entity.generation() {
            return None;
        }
        slot.location
    }

    fn find_entity_location(&self, entity: Entity) -> Result<EntityLocation, String> {
        self.entity_location(entity).ok_or_else(|| {
            format!(
                "stale entity handle ({}:{})",
                entity.index(),
                entity.generation()
            )
        })
    }

    fn try_allocate_entity(&mut self) -> Result<Entity, String> {
        let index = if let Some(index) = self.free_indices.pop() {
            index
        } else {
            if self.slots.len() >= Entity::PLACEHOLDER_BIT as usize {
                return Err("entity index space exhausted".to_string());
            }
            self.slots.push(EntitySlot::empty());
            (self.slots.len() - 1) as u32
        };
        let slot = &mut self.slots[index as usize];
        if slot.generation == 0 {
            slot.generation = 1;
        }
        slot.alive = true;
        slot.location = None;
        Ok(Entity::from_parts(index, slot.generation))
    }

    fn free_entity_slot(&mut self, entity: Entity) {
        if let Some(slot) = self.slots.get_mut(entity.index() as usize) {
            slot.alive = false;
            slot.location = None;
            slot.generation = slot.generation.wrapping_add(1);
            if slot.generation == 0 {
                slot.generation = 1;
            }
        }
        self.free_indices.push(entity.index());
    }

    fn set_entity_location(&mut self, entity: Entity, location: EntityLocation) {
        if let Some(slot) = self.slots.get_mut(entity.index() as usize) {
            slot.location = Some(location);
        }
    }

    fn validate_component_value(&self, value: &ComponentValue) -> Result<(), String> {
        let Some(component) = self.registry.component(value.type_id) else {
            return Err(format!("unknown component type 0x{:016x}", value.type_id));
        };
        if value.bytes.len() != component.layout.size as usize {
            return Err(format!(
                "component '{}' expects {} bytes but got {}",
                component.qualified_name,
                component.layout.size,
                value.bytes.len()
            ));
        }
        Ok(())
    }

    fn ensure_archetype(&mut self, key: Vec<u64>) -> Result<u32, EcsError> {
        if let Some(&index) = self.archetype_index.get(&key) {
            return Ok(index);
        }
        if key.len() > 64 {
            return Err(EcsError::TooManyComponents(key.len()));
        }
        let mut columns = Vec::with_capacity(key.len());
        for type_id in &key {
            let Some(component) = self.registry.component(*type_id) else {
                return Err(EcsError::UnknownComponent(*type_id));
            };
            columns.push(ColumnInfo {
                type_id: *type_id,
                size: component.layout.size,
                align: component.layout.align,
            });
        }
        let archetype = Archetype::new(key.clone(), columns, self.domain.clone())?;
        let index = self.archetypes.len() as u32;
        self.archetypes.push(archetype);
        self.archetype_index.insert(key, index);
        Ok(index)
    }

    fn add_relation_reverse(&mut self, relation_type: u64, target: Entity, source: Entity) {
        self.reverse_relations
            .entry((relation_type, target))
            .or_default()
            .insert(source);
    }

    fn remove_relation_reverse(&mut self, relation_type: u64, target: Entity, source: Entity) {
        let key = (relation_type, target);
        let remove_key = if let Some(set) = self.reverse_relations.get_mut(&key) {
            set.remove(&source);
            set.is_empty()
        } else {
            false
        };
        if remove_key {
            self.reverse_relations.remove(&key);
        }
    }

    /// Apply buffered commands in order and collect a canonical change set.
    pub fn commit(&mut self, buffers: &mut [CommandBuffer]) -> CommitResult {
        let mut changes = ChangeSet::default();
        let mut spawned = Vec::new();
        let mut errors = Vec::new();
        let mut group_placeholder_tables = Vec::with_capacity(buffers.len());
        for (buffer_index, buffer) in buffers.iter_mut().enumerate() {
            let commands = std::mem::take(&mut buffer.commands);
            let mut placeholders: Vec<Option<Entity>> = Vec::new();
            let mut group_placeholders: Vec<Option<GroupId>> = Vec::new();
            for (command_index, command) in commands.into_iter().enumerate() {
                if let Err(message) = self.apply_command(
                    command,
                    &mut changes,
                    &mut spawned,
                    &mut placeholders,
                    &mut group_placeholders,
                ) {
                    errors.push(CommandError {
                        buffer: buffer_index,
                        command: command_index,
                        message,
                    });
                }
            }
            group_placeholder_tables.push(group_placeholders);
        }
        self.collect_modified(&mut changes);
        changes.finalize();
        CommitResult {
            changes,
            spawned,
            errors,
            group_placeholders: group_placeholder_tables,
        }
    }

    /// Convenience wrapper for committing a single buffer.
    pub fn commit_one(&mut self, buffer: &mut CommandBuffer) -> CommitResult {
        self.commit(std::slice::from_mut(buffer))
    }

    fn apply_command(
        &mut self,
        command: Command,
        changes: &mut ChangeSet,
        spawned: &mut Vec<Entity>,
        placeholders: &mut Vec<Option<Entity>>,
        group_placeholders: &mut Vec<Option<GroupId>>,
    ) -> Result<(), String> {
        match command {
            Command::Spawn {
                mut components,
                placeholder,
            } => {
                if let Some(slot) = placeholder
                    && placeholders
                        .get(slot as usize)
                        .is_some_and(|entry| entry.is_some())
                {
                    return Err(format!("duplicate placeholder slot {slot}"));
                }
                components.sort_by_key(|value| value.type_id);
                for pair in components.windows(2) {
                    if pair[0].type_id == pair[1].type_id {
                        return Err(format!(
                            "duplicate component 0x{:016x} in spawn command",
                            pair[0].type_id
                        ));
                    }
                }
                for value in &mut components {
                    self.validate_component_value(value)?;
                    if let Some(relation) = self.relations.get(&value.type_id).copied() {
                        resolve_relation_value(value, relation, placeholders)?;
                        let target =
                            relation_target_from_bytes(&value.bytes, relation.target_offset);
                        if !self.is_alive(target) {
                            return Err(format!(
                                "relation target ({}:{}) is not alive",
                                target.index(),
                                target.generation()
                            ));
                        }
                    }
                }
                let key: Vec<u64> = components.iter().map(|value| value.type_id).collect();
                let archetype_index = self
                    .ensure_archetype(key)
                    .map_err(|error| error.to_string())?;
                let entity = self.try_allocate_entity()?;
                let allocation = self.archetypes[archetype_index as usize].allocate_row();
                let (block, row) = match allocation {
                    Ok(location) => location,
                    Err(error) => {
                        self.free_entity_slot(entity);
                        return Err(error.to_string());
                    }
                };
                {
                    let archetype = &self.archetypes[archetype_index as usize];
                    archetype.set_entity(block, row, entity);
                    for (column, value) in components.iter().enumerate() {
                        archetype.write_column(block, row, column, &value.bytes);
                    }
                }
                self.set_entity_location(
                    entity,
                    EntityLocation {
                        archetype: archetype_index,
                        block,
                        row,
                    },
                );
                self.alive_entities += 1;
                for value in &components {
                    if let Some(relation) = self.relations.get(&value.type_id).copied() {
                        let target =
                            relation_target_from_bytes(&value.bytes, relation.target_offset);
                        self.add_relation_reverse(value.type_id, target, entity);
                    }
                    changes.added_components.push(ComponentChange {
                        entity,
                        type_id: value.type_id,
                    });
                }
                changes.added_entities.push(entity);
                spawned.push(entity);
                if let Some(slot) = placeholder {
                    let slot = slot as usize;
                    if placeholders.len() <= slot {
                        placeholders.resize(slot + 1, None);
                    }
                    placeholders[slot] = Some(entity);
                }
                Ok(())
            }
            Command::Despawn { entity } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let location = self.find_entity_location(entity)?;
                let archetype_index = location.archetype as usize;
                let key = self.archetypes[archetype_index].key.clone();
                let mut removed = Vec::with_capacity(key.len());
                let mut relation_entries = Vec::new();
                for (column, type_id) in key.iter().enumerate() {
                    let bytes = self.archetypes[archetype_index]
                        .column_slice(location.block, location.row, column)
                        .to_vec();
                    if let Some(relation) = self.relations.get(type_id).copied() {
                        let target = relation_target_from_bytes(&bytes, relation.target_offset);
                        relation_entries.push((*type_id, target));
                    }
                    removed.push(RemovedComponent {
                        entity,
                        type_id: *type_id,
                        value: bytes,
                    });
                }
                let memberships =
                    self.archetypes[archetype_index].groups_of(location.block, location.row);
                for group in memberships {
                    changes
                        .removed_group_members
                        .push(GroupMembershipChange { group, entity });
                }
                let dependent_relations: Vec<(u64, Vec<Entity>)> = self
                    .reverse_relations
                    .iter()
                    .filter(|((_, target), sources)| *target == entity && !sources.is_empty())
                    .map(|((relation_type, _), sources)| {
                        (*relation_type, sources.iter().copied().collect())
                    })
                    .collect();
                for (relation_type, target) in relation_entries {
                    self.remove_relation_reverse(relation_type, target, entity);
                }
                self.reverse_relations
                    .retain(|(_, target), _| *target != entity);
                let moved =
                    self.archetypes[archetype_index].remove_row(location.block, location.row);
                if let Some((moved_entity, new_row)) = moved
                    && let Some(slot) = self.slots.get_mut(moved_entity.index() as usize)
                    && let Some(moved_location) = slot.location.as_mut()
                {
                    moved_location.row = new_row;
                }
                self.free_entity_slot(entity);
                self.alive_entities -= 1;
                changes.removed_entities.push(entity);
                changes.removed_components.extend(removed);
                // Reverse relations targeting the despawned entity are gone;
                // detach the corresponding components from surviving sources
                // so no entity keeps a dangling relation target.
                for (relation_type, sources) in dependent_relations {
                    for source in sources {
                        if source != entity && self.is_alive(source) {
                            self.apply_command(
                                Command::RemoveComponent {
                                    entity: source,
                                    type_id: relation_type,
                                },
                                changes,
                                spawned,
                                placeholders,
                                group_placeholders,
                            )?;
                        }
                    }
                }
                Ok(())
            }
            Command::AddComponent { entity, mut value } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let location = self.find_entity_location(entity)?;
                self.validate_component_value(&value)?;
                if let Some(relation) = self.relations.get(&value.type_id).copied() {
                    resolve_relation_value(&mut value, relation, placeholders)?;
                }
                let old_index = location.archetype as usize;
                let old_archetype = &self.archetypes[old_index];
                if old_archetype.column_index(value.type_id).is_some() {
                    return Err(format!(
                        "entity already has component 0x{:016x}",
                        value.type_id
                    ));
                }
                if let Some(relation) = self.relations.get(&value.type_id).copied() {
                    let target = relation_target_from_bytes(&value.bytes, relation.target_offset);
                    if !self.is_alive(target) {
                        return Err(format!(
                            "relation target ({}:{}) is not alive",
                            target.index(),
                            target.generation()
                        ));
                    }
                }
                let mut key = old_archetype.key.clone();
                let insert_at = key
                    .binary_search(&value.type_id)
                    .unwrap_or_else(|position| position);
                key.insert(insert_at, value.type_id);
                let new_index = self
                    .ensure_archetype(key)
                    .map_err(|error| error.to_string())?;
                let memberships =
                    self.archetypes[old_index].groups_of(location.block, location.row);
                let (new_block, new_row) = self.archetypes[new_index as usize]
                    .allocate_row()
                    .map_err(|error| error.to_string())?;
                {
                    let old_archetype = &self.archetypes[old_index];
                    let new_archetype = &self.archetypes[new_index as usize];
                    new_archetype.set_entity(new_block, new_row, entity);
                    for (new_column, type_id) in new_archetype.key.iter().enumerate() {
                        if *type_id == value.type_id {
                            new_archetype.write_column(
                                new_block,
                                new_row,
                                new_column,
                                &value.bytes,
                            );
                        } else {
                            let old_column = old_archetype
                                .column_index(*type_id)
                                .expect("shared column exists");
                            let bytes = old_archetype.column_slice(
                                location.block,
                                location.row,
                                old_column,
                            );
                            new_archetype.write_column(new_block, new_row, new_column, bytes);
                        }
                    }
                    let old_bits = old_archetype.modified_bits(location.block, location.row);
                    for (old_column, column) in old_archetype.columns.iter().enumerate() {
                        if old_bits & (1u64 << old_column) != 0
                            && let Some(new_column) = new_archetype.column_index(column.type_id)
                        {
                            new_archetype.mark_modified(new_block, new_row, new_column);
                        }
                    }
                }
                self.archetypes[new_index as usize].set_groups_for_row(
                    new_block,
                    new_row,
                    &memberships,
                );
                let moved = self.archetypes[old_index].remove_row(location.block, location.row);
                if let Some((moved_entity, new_moved_row)) = moved
                    && let Some(slot) = self.slots.get_mut(moved_entity.index() as usize)
                    && let Some(moved_location) = slot.location.as_mut()
                {
                    moved_location.row = new_moved_row;
                }
                self.set_entity_location(
                    entity,
                    EntityLocation {
                        archetype: new_index,
                        block: new_block,
                        row: new_row,
                    },
                );
                if let Some(relation) = self.relations.get(&value.type_id).copied() {
                    let target = relation_target_from_bytes(&value.bytes, relation.target_offset);
                    self.add_relation_reverse(value.type_id, target, entity);
                }
                changes.added_components.push(ComponentChange {
                    entity,
                    type_id: value.type_id,
                });
                Ok(())
            }
            Command::RemoveComponent { entity, type_id } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let location = self.find_entity_location(entity)?;
                if self.registry.component(type_id).is_none() {
                    return Err(format!("unknown component type 0x{type_id:016x}"));
                }
                let old_index = location.archetype as usize;
                let old_archetype = &self.archetypes[old_index];
                let Some(old_column) = old_archetype.column_index(type_id) else {
                    return Err(format!("entity is missing component 0x{type_id:016x}"));
                };
                let snapshot = old_archetype
                    .column_slice(location.block, location.row, old_column)
                    .to_vec();
                let relation_target =
                    self.relations.get(&type_id).copied().map(|relation| {
                        relation_target_from_bytes(&snapshot, relation.target_offset)
                    });
                let mut key = old_archetype.key.clone();
                let remove_at = key
                    .binary_search(&type_id)
                    .expect("component exists in archetype");
                key.remove(remove_at);
                let new_index = self
                    .ensure_archetype(key)
                    .map_err(|error| error.to_string())?;
                let memberships =
                    self.archetypes[old_index].groups_of(location.block, location.row);
                let (new_block, new_row) = self.archetypes[new_index as usize]
                    .allocate_row()
                    .map_err(|error| error.to_string())?;
                {
                    let old_archetype = &self.archetypes[old_index];
                    let new_archetype = &self.archetypes[new_index as usize];
                    new_archetype.set_entity(new_block, new_row, entity);
                    for (new_column, shared_type) in new_archetype.key.iter().enumerate() {
                        let old_column = old_archetype
                            .column_index(*shared_type)
                            .expect("shared column exists");
                        let bytes =
                            old_archetype.column_slice(location.block, location.row, old_column);
                        new_archetype.write_column(new_block, new_row, new_column, bytes);
                    }
                    let old_bits = old_archetype.modified_bits(location.block, location.row);
                    for (old_column, column) in old_archetype.columns.iter().enumerate() {
                        if old_bits & (1u64 << old_column) != 0
                            && let Some(new_column) = new_archetype.column_index(column.type_id)
                        {
                            new_archetype.mark_modified(new_block, new_row, new_column);
                        }
                    }
                }
                self.archetypes[new_index as usize].set_groups_for_row(
                    new_block,
                    new_row,
                    &memberships,
                );
                let moved = self.archetypes[old_index].remove_row(location.block, location.row);
                if let Some((moved_entity, new_moved_row)) = moved
                    && let Some(slot) = self.slots.get_mut(moved_entity.index() as usize)
                    && let Some(moved_location) = slot.location.as_mut()
                {
                    moved_location.row = new_moved_row;
                }
                self.set_entity_location(
                    entity,
                    EntityLocation {
                        archetype: new_index,
                        block: new_block,
                        row: new_row,
                    },
                );
                if let Some(target) = relation_target {
                    self.remove_relation_reverse(type_id, target, entity);
                }
                changes.removed_components.push(RemovedComponent {
                    entity,
                    type_id,
                    value: snapshot,
                });
                Ok(())
            }
            Command::SetComponent { entity, mut value } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let location = self.find_entity_location(entity)?;
                self.validate_component_value(&value)?;
                if let Some(relation) = self.relations.get(&value.type_id).copied() {
                    resolve_relation_value(&mut value, relation, placeholders)?;
                }
                let archetype_index = location.archetype as usize;
                let archetype = &self.archetypes[archetype_index];
                let Some(column) = archetype.column_index(value.type_id) else {
                    return Err(format!(
                        "entity is missing component 0x{:016x}",
                        value.type_id
                    ));
                };
                let mut relation_change = None;
                if let Some(relation) = self.relations.get(&value.type_id).copied() {
                    let old_bytes = archetype
                        .column_slice(location.block, location.row, column)
                        .to_vec();
                    let old_target = relation_target_from_bytes(&old_bytes, relation.target_offset);
                    let new_target =
                        relation_target_from_bytes(&value.bytes, relation.target_offset);
                    if !self.is_alive(new_target) {
                        return Err(format!(
                            "relation target ({}:{}) is not alive",
                            new_target.index(),
                            new_target.generation()
                        ));
                    }
                    relation_change = Some((old_target, new_target));
                }
                archetype.write_column(location.block, location.row, column, &value.bytes);
                archetype.mark_modified(location.block, location.row, column);
                if let Some((old_target, new_target)) = relation_change
                    && old_target != new_target
                {
                    self.remove_relation_reverse(value.type_id, old_target, entity);
                    self.add_relation_reverse(value.type_id, new_target, entity);
                }
                Ok(())
            }
            Command::AddToGroup { entity, group } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let group = resolve_group_placeholder(group, group_placeholders)?;
                let location = self.find_entity_location(entity)?;
                if !self.groups.contains_key(&group) {
                    return Err(format!("unknown group {group}"));
                }
                let archetype = &mut self.archetypes[location.archetype as usize];
                if !archetype.group_contains(location.block, location.row, group) {
                    archetype.set_group(location.block, location.row, group, true);
                    changes
                        .added_group_members
                        .push(GroupMembershipChange { group, entity });
                }
                Ok(())
            }
            Command::RemoveFromGroup { entity, group } => {
                let entity = resolve_placeholder(entity, placeholders)?;
                let group = resolve_group_placeholder(group, group_placeholders)?;
                let location = self.find_entity_location(entity)?;
                if !self.groups.contains_key(&group) {
                    return Err(format!("unknown group {group}"));
                }
                let archetype = &mut self.archetypes[location.archetype as usize];
                if archetype.group_contains(location.block, location.row, group) {
                    archetype.set_group(location.block, location.row, group, false);
                    changes
                        .removed_group_members
                        .push(GroupMembershipChange { group, entity });
                }
                Ok(())
            }
            Command::DestroyGroup { group } => {
                let group = resolve_group_placeholder(group, group_placeholders)?;
                if !self.groups.contains_key(&group) {
                    return Err(format!("unknown group {group}"));
                }
                let mut removed = Vec::new();
                for archetype in &mut self.archetypes {
                    for entity in archetype.entities_in_group(group) {
                        removed.push(GroupMembershipChange { group, entity });
                    }
                    archetype.clear_group(group);
                }
                self.groups.remove(&group);
                changes.destroyed_groups.push(group);
                changes.removed_group_members.extend(removed);
                Ok(())
            }
            Command::CreateGroup { name, placeholder } => {
                if let Some(slot) = placeholder
                    && group_placeholders
                        .get(slot as usize)
                        .is_some_and(|entry| entry.is_some())
                {
                    return Err(format!("duplicate group placeholder slot {slot}"));
                }
                let group = self.create_group(name);
                changes.created_groups.push(group);
                if let Some(slot) = placeholder {
                    let slot = slot as usize;
                    if group_placeholders.len() <= slot {
                        group_placeholders.resize(slot + 1, None);
                    }
                    group_placeholders[slot] = Some(group);
                }
                Ok(())
            }
        }
    }

    fn collect_modified(&mut self, changes: &mut ChangeSet) {
        for archetype in &self.archetypes {
            for block_index in 0..archetype.blocks.len() {
                let count = archetype.blocks[block_index].count;
                for row in 0..count {
                    let bits = archetype.take_modified_bits(block_index as u32, row as u32);
                    if bits == 0 {
                        continue;
                    }
                    let entity = archetype.entity(block_index as u32, row as u32);
                    for (column, info) in archetype.columns.iter().enumerate() {
                        if bits & (1u64 << column) != 0 {
                            changes.modified_components.push(ComponentChange {
                                entity,
                                type_id: info.type_id,
                            });
                        }
                    }
                }
            }
        }
        for (type_id, entry) in &self.resources {
            if entry.modified.swap(false, Ordering::SeqCst) {
                changes.modified_resources.push(*type_id);
            }
        }
    }
}

fn resolve_relation_value(
    value: &mut ComponentValue,
    relation: RelationDesc,
    placeholders: &[Option<Entity>],
) -> Result<(), String> {
    let offset = relation.target_offset as usize;
    if value.bytes.len() < offset + 8 {
        return Err(format!(
            "relation component 0x{:016x} is smaller than its target offset",
            value.type_id
        ));
    }
    let target = relation_target_from_bytes(&value.bytes, relation.target_offset);
    let resolved = resolve_placeholder(target, placeholders)?;
    if resolved != target {
        value.bytes[offset..offset + 4].copy_from_slice(&resolved.index().to_ne_bytes());
        value.bytes[offset + 4..offset + 8].copy_from_slice(&resolved.generation().to_ne_bytes());
    }
    Ok(())
}

fn resolve_placeholder(entity: Entity, placeholders: &[Option<Entity>]) -> Result<Entity, String> {
    if !entity.is_placeholder() {
        return Ok(entity);
    }
    if entity.generation() != 0 {
        return Err(format!(
            "invalid placeholder handle ({}:{})",
            entity.index(),
            entity.generation()
        ));
    }
    let slot = entity.placeholder_slot() as usize;
    placeholders
        .get(slot)
        .copied()
        .flatten()
        .ok_or_else(|| format!("unresolved placeholder slot {slot}"))
}

fn resolve_group_placeholder(
    group: GroupId,
    placeholders: &[Option<GroupId>],
) -> Result<GroupId, String> {
    if !group_is_placeholder(group) {
        return Ok(group);
    }
    let slot = group_placeholder_slot(group) as usize;
    placeholders
        .get(slot)
        .copied()
        .flatten()
        .ok_or_else(|| format!("unresolved group placeholder slot {slot}"))
}

pub(crate) fn relation_target_from_bytes(bytes: &[u8], offset: u32) -> Entity {
    let offset = offset as usize;
    let index = u32::from_ne_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]);
    let generation = u32::from_ne_bytes([
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ]);
    Entity::from_parts(index, generation)
}
