//! Entity handles

use resonate_schemas::EntityHandle;

/// 64-bit entity handle: low 32 bits index, high 32 bits generation.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Entity {
    index: u32,
    generation: u32,
}

impl Entity {
    /// All-zero invalid handle.
    pub const INVALID: Self = Self {
        index: 0,
        generation: 0,
    };

    /// Index bit reserved for command-buffer placeholders; real allocations
    /// stay below this bit.
    pub const PLACEHOLDER_BIT: u32 = 0x8000_0000;

    #[inline]
    pub const fn from_parts(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// Raw 64-bit handle: `(generation << 32) | index`.
    #[inline]
    pub const fn to_raw(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            index: (raw & 0xffff_ffff) as u32,
            generation: (raw >> 32) as u32,
        }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        !(self.index == 0 && self.generation == 0)
    }

    /// Whether this handle is a command-buffer placeholder.
    #[inline]
    pub const fn is_placeholder(self) -> bool {
        self.index & Self::PLACEHOLDER_BIT != 0
    }

    /// Slot number of a placeholder handle; meaningful only when
    /// [`Entity::is_placeholder`] is true.
    #[inline]
    pub const fn placeholder_slot(self) -> u32 {
        self.index & !Self::PLACEHOLDER_BIT
    }

    /// Build a placeholder handle with generation zero.
    #[inline]
    pub const fn placeholder(slot: u32) -> Self {
        Self {
            index: Self::PLACEHOLDER_BIT | (slot & !Self::PLACEHOLDER_BIT),
            generation: 0,
        }
    }
}

impl From<Entity> for EntityHandle {
    fn from(entity: Entity) -> Self {
        Self::new(entity.index, entity.generation)
    }
}

impl From<EntityHandle> for Entity {
    fn from(handle: EntityHandle) -> Self {
        Self::from_parts(handle.index, handle.generation)
    }
}

/// Stored generation, liveness, and storage location of an entity index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntitySlot {
    pub generation: u32,
    pub alive: bool,
    pub location: Option<EntityLocation>,
}

impl EntitySlot {
    pub(crate) const fn empty() -> Self {
        Self {
            generation: 0,
            alive: false,
            location: None,
        }
    }
}

/// Storage coordinates of a live entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntityLocation {
    pub archetype: u32,
    pub block: u32,
    pub row: u32,
}

const _: () = {
    assert!(core::mem::size_of::<Entity>() == 8);
    assert!(core::mem::align_of::<Entity>() == 4);
};
