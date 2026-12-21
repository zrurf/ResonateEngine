//! Deferred structural commands

use crate::entity::Entity;
use crate::ids::{GroupId, group_placeholder};

/// Component type id plus raw POD bytes matching its schema layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentValue {
    pub type_id: u64,
    pub bytes: Vec<u8>,
}

impl ComponentValue {
    pub fn new(type_id: u64, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            type_id,
            bytes: bytes.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Spawn {
        components: Vec<ComponentValue>,
        placeholder: Option<u32>,
    },
    Despawn {
        entity: Entity,
    },
    AddComponent {
        entity: Entity,
        value: ComponentValue,
    },
    RemoveComponent {
        entity: Entity,
        type_id: u64,
    },
    SetComponent {
        entity: Entity,
        value: ComponentValue,
    },
    AddToGroup {
        entity: Entity,
        group: GroupId,
    },
    RemoveFromGroup {
        entity: Entity,
        group: GroupId,
    },
    DestroyGroup {
        group: GroupId,
    },
    CreateGroup {
        name: String,
        placeholder: Option<u32>,
    },
}

/// Buffer of structure-changing commands applied at a commit point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandBuffer {
    pub(crate) commands: Vec<Command>,
    next_placeholder: u32,
}

impl CommandBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(&mut self, components: impl IntoIterator<Item = ComponentValue>) {
        self.commands.push(Command::Spawn {
            components: components.into_iter().collect(),
            placeholder: None,
        });
    }

    /// Spawn an entity and return a placeholder handle that later commands in
    /// this buffer may reference. The placeholder resolves to the real handle
    /// when the buffer is committed and is never valid outside that commit.
    pub fn spawn_placeholder(
        &mut self,
        components: impl IntoIterator<Item = ComponentValue>,
    ) -> Entity {
        let slot = self.next_placeholder;
        assert!(
            slot < Entity::PLACEHOLDER_BIT,
            "command buffer exhausted placeholder slots"
        );
        self.next_placeholder += 1;
        self.commands.push(Command::Spawn {
            components: components.into_iter().collect(),
            placeholder: Some(slot),
        });
        Entity::placeholder(slot)
    }

    pub fn despawn(&mut self, entity: Entity) {
        self.commands.push(Command::Despawn { entity });
    }

    pub fn add_component(&mut self, entity: Entity, value: ComponentValue) {
        self.commands.push(Command::AddComponent { entity, value });
    }

    pub fn remove_component(&mut self, entity: Entity, type_id: u64) {
        self.commands
            .push(Command::RemoveComponent { entity, type_id });
    }

    pub fn set_component(&mut self, entity: Entity, value: ComponentValue) {
        self.commands.push(Command::SetComponent { entity, value });
    }

    pub fn add_to_group(&mut self, entity: Entity, group: GroupId) {
        self.commands.push(Command::AddToGroup { entity, group });
    }

    pub fn remove_from_group(&mut self, entity: Entity, group: GroupId) {
        self.commands
            .push(Command::RemoveFromGroup { entity, group });
    }

    /// Destroy a group at the next commit and clear all of its memberships.
    pub fn destroy_group(&mut self, group: GroupId) {
        self.commands.push(Command::DestroyGroup { group });
    }

    /// Create a named group at the next commit.
    ///
    /// Returns a placeholder group identifier that later commands in this
    /// buffer may reference for membership changes or destruction. The
    /// placeholder resolves to the real identifier in [`crate::CommitResult`]
    /// and is never valid outside that commit.
    pub fn create_group(&mut self, name: impl Into<String>) -> GroupId {
        let slot = self.next_placeholder;
        assert!(
            slot < crate::ids::GROUP_PLACEHOLDER_BIT,
            "command buffer exhausted placeholder slots"
        );
        self.next_placeholder += 1;
        self.commands.push(Command::CreateGroup {
            name: name.into(),
            placeholder: Some(slot),
        });
        group_placeholder(slot)
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }
}
