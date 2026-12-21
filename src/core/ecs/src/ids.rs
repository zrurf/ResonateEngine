//! Shared numeric identifiers

/// Memory group identifier inside a World.
///
/// Bit 31 is reserved for command-buffer placeholders; real group identifiers
/// stay below [`GROUP_PLACEHOLDER_BIT`].
pub type GroupId = u32;

/// Highest bit reserved for deferred group placeholders.
pub const GROUP_PLACEHOLDER_BIT: GroupId = 0x8000_0000;

/// Whether a group identifier encodes a command-buffer placeholder.
pub const fn group_is_placeholder(group: GroupId) -> bool {
    group & GROUP_PLACEHOLDER_BIT != 0
}

/// Placeholder slot encoded in a deferred group identifier.
pub const fn group_placeholder_slot(group: GroupId) -> u32 {
    group & !GROUP_PLACEHOLDER_BIT
}

/// Build a deferred group placeholder for a command-buffer slot.
pub const fn group_placeholder(slot: u32) -> GroupId {
    GROUP_PLACEHOLDER_BIT | (slot & !GROUP_PLACEHOLDER_BIT)
}

/// Stable system identifier (hash of the system name).
pub type SystemId = u64;
