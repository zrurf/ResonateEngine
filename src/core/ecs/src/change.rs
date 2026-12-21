//! Deterministic commit change sets

use crate::entity::Entity;
use crate::ids::GroupId;

/// One component reference on an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComponentChange {
    pub entity: Entity,
    pub type_id: u64,
}

/// Removed component with a snapshot of its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedComponent {
    pub entity: Entity,
    pub type_id: u64,
    pub value: Vec<u8>,
}

/// One entity/group membership relation change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GroupMembershipChange {
    pub group: GroupId,
    pub entity: Entity,
}

/// Changes produced by one commit point, sorted by entity and type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeSet {
    pub added_entities: Vec<Entity>,
    pub removed_entities: Vec<Entity>,
    pub added_components: Vec<ComponentChange>,
    pub removed_components: Vec<RemovedComponent>,
    pub modified_components: Vec<ComponentChange>,
    pub modified_resources: Vec<u64>,
    pub created_groups: Vec<GroupId>,
    pub destroyed_groups: Vec<GroupId>,
    pub added_group_members: Vec<GroupMembershipChange>,
    pub removed_group_members: Vec<GroupMembershipChange>,
}

impl ChangeSet {
    /// Sort and deduplicate all records into canonical order.
    pub fn finalize(&mut self) {
        self.added_entities.sort();
        self.added_entities.dedup();
        self.removed_entities.sort();
        self.removed_entities.dedup();
        self.added_components.sort();
        self.added_components.dedup();
        self.modified_components.sort();
        self.modified_components.dedup();
        self.removed_components
            .sort_by(|a, b| (a.entity, a.type_id, &a.value).cmp(&(b.entity, b.type_id, &b.value)));
        self.modified_resources.sort_unstable();
        self.modified_resources.dedup();
        self.created_groups.sort_unstable();
        self.created_groups.dedup();
        self.destroyed_groups.sort_unstable();
        self.destroyed_groups.dedup();
        self.added_group_members.sort();
        self.added_group_members.dedup();
        self.removed_group_members.sort();
        self.removed_group_members.dedup();
    }
}
