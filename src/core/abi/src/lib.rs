//! Stable C ABI types shared with the managed business layer
//!
//! These layouts are mirrored by `Resonate.Contracts.Interop` and verified in
//! both Rust and C# tests. Pointers passed inside an invocation are borrowed
//! only for the duration of the callback.

use std::ffi::c_void;

pub use resonate_schemas::EntityHandle;

/// ABI version checked by both native callers and managed entry points.
/// Pre-release layout changes keep version 1; increment only after an explicit
/// release introduces a compatibility break.
pub const ABI_VERSION: u32 = 1;

pub const STATUS_OK: i32 = 0;
pub const STATUS_INVALID_ARGUMENT: i32 = -1;
pub const STATUS_UNSUPPORTED_VERSION: i32 = -2;
pub const STATUS_MANAGED_EXCEPTION: i32 = -3;
pub const STATUS_UNKNOWN_SYSTEM: i32 = -4;
pub const STATUS_INVALID_ENTITY: i32 = -5;
pub const STATUS_INVALID_COMMAND: i32 = -6;
pub const STATUS_INVALID_EVENT: i32 = -7;

pub const COMMAND_DESPAWN: u32 = 0;
pub const COMMAND_ADD_COMPONENT: u32 = 1;
pub const COMMAND_REMOVE_COMPONENT: u32 = 2;
pub const COMMAND_SET_COMPONENT: u32 = 3;
pub const COMMAND_ADD_TO_GROUP: u32 = 4;
pub const COMMAND_REMOVE_FROM_GROUP: u32 = 5;
/// Spawn an empty entity for a provisional placeholder handle in `entity`;
/// later commands in the same invocation resolve that placeholder.
pub const COMMAND_SPAWN: u32 = 6;

/// Borrowed view of one component column for `entity_count` rows.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ComponentColumnView {
    pub type_id: u64,
    pub data: *mut u8,
    pub stride: u32,
    pub element_size: u32,
}

/// One structural command pushed from managed code.
///
/// `data` borrows component bytes only during the push call; the native sink
/// copies the payload immediately.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedCommand {
    pub kind: u32,
    pub reserved: u32,
    pub entity: EntityHandle,
    pub type_id: u64,
    pub data: *const u8,
    pub data_length: u32,
    pub reserved2: u32,
}

/// One event pushed from managed code to the commit-delayed event queue.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedEvent {
    pub event_type: u64,
    pub data: *const u8,
    pub data_length: u32,
    pub reserved: u32,
}

/// Native callback that appends a managed event to the active queue.
pub type ManagedEventPushFn = unsafe extern "C" fn(*mut c_void, *const ManagedEvent) -> i32;

/// Opaque event sink passed to a managed system invocation.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedEventSink {
    pub context: *mut c_void,
    pub push: Option<ManagedEventPushFn>,
}

/// Native callback that appends a managed command to the active buffer.
pub type ManagedCommandPushFn = unsafe extern "C" fn(*mut c_void, *const ManagedCommand) -> i32;

/// Opaque command sink passed to a managed system invocation.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedCommandSink {
    pub context: *mut c_void,
    pub push: Option<ManagedCommandPushFn>,
}

/// Invocation record passed by the native scheduler to a managed system entry.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedSystemInvocation {
    pub abi_version: u32,
    pub phase: u32,
    pub column_count: u32,
    pub entity_count: u32,
    pub system_id: u64,
    pub frame_number: u64,
    pub tick_id: u64,
    pub entities: *const EntityHandle,
    pub columns: *const ComponentColumnView,
    pub commands: *const ManagedCommandSink,
    pub events: *const ManagedEventSink,
}

/// Fixed managed entry signature invoked by the native scheduler.
pub type ManagedSystemEntry = unsafe extern "C" fn(*const ManagedSystemInvocation) -> i32;

impl ManagedSystemInvocation {
    /// Check ABI version and basic pointer/count invariants.
    pub fn validate(&self) -> Result<(), i32> {
        if self.abi_version != ABI_VERSION {
            return Err(STATUS_UNSUPPORTED_VERSION);
        }
        if self.entity_count > i32::MAX as u32 || self.column_count > i32::MAX as u32 {
            return Err(STATUS_INVALID_ARGUMENT);
        }
        if self.entity_count > 0 && self.entities.is_null() {
            return Err(STATUS_INVALID_ARGUMENT);
        }
        if self.column_count > 0 && self.columns.is_null() {
            return Err(STATUS_INVALID_ARGUMENT);
        }
        Ok(())
    }
}

const _: () = {
    assert!(std::mem::size_of::<ComponentColumnView>() == 24);
    assert!(std::mem::align_of::<ComponentColumnView>() == 8);
    assert!(std::mem::offset_of!(ComponentColumnView, type_id) == 0);
    assert!(std::mem::offset_of!(ComponentColumnView, data) == 8);
    assert!(std::mem::offset_of!(ComponentColumnView, stride) == 16);
    assert!(std::mem::offset_of!(ComponentColumnView, element_size) == 20);

    assert!(std::mem::size_of::<ManagedCommand>() == 40);
    assert!(std::mem::align_of::<ManagedCommand>() == 8);
    assert!(std::mem::offset_of!(ManagedCommand, kind) == 0);
    assert!(std::mem::offset_of!(ManagedCommand, reserved) == 4);
    assert!(std::mem::offset_of!(ManagedCommand, entity) == 8);
    assert!(std::mem::offset_of!(ManagedCommand, type_id) == 16);
    assert!(std::mem::offset_of!(ManagedCommand, data) == 24);
    assert!(std::mem::offset_of!(ManagedCommand, data_length) == 32);
    assert!(std::mem::offset_of!(ManagedCommand, reserved2) == 36);

    assert!(std::mem::size_of::<ManagedEvent>() == 24);
    assert!(std::mem::align_of::<ManagedEvent>() == 8);
    assert!(std::mem::offset_of!(ManagedEvent, event_type) == 0);
    assert!(std::mem::offset_of!(ManagedEvent, data) == 8);
    assert!(std::mem::offset_of!(ManagedEvent, data_length) == 16);
    assert!(std::mem::offset_of!(ManagedEvent, reserved) == 20);

    assert!(std::mem::size_of::<ManagedEventSink>() == 16);
    assert!(std::mem::align_of::<ManagedEventSink>() == 8);
    assert!(std::mem::offset_of!(ManagedEventSink, context) == 0);
    assert!(std::mem::offset_of!(ManagedEventSink, push) == 8);

    assert!(std::mem::size_of::<ManagedCommandSink>() == 16);
    assert!(std::mem::align_of::<ManagedCommandSink>() == 8);
    assert!(std::mem::offset_of!(ManagedCommandSink, context) == 0);
    assert!(std::mem::offset_of!(ManagedCommandSink, push) == 8);

    assert!(std::mem::size_of::<ManagedSystemInvocation>() == 72);
    assert!(std::mem::align_of::<ManagedSystemInvocation>() == 8);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, abi_version) == 0);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, phase) == 4);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, column_count) == 8);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, entity_count) == 12);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, system_id) == 16);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, frame_number) == 24);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, tick_id) == 32);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, entities) == 40);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, columns) == 48);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, commands) == 56);
    assert!(std::mem::offset_of!(ManagedSystemInvocation, events) == 64);
};
