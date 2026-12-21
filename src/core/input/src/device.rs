use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Unique input device instance identifier within one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputDeviceId(pub u64);

/// Stable pointer stream identifier while the stream is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PointerId(pub u32);

/// Pointer category used to select primary pointers per category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PointerKind {
    Mouse,
    Pen,
    Touch,
}

/// Opaque consumer identifier used for pointer capture and routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputRouteId(pub u64);

/// Platform-independent physical key position code.
///
/// Values are stable engine codes; platform backends map native scan codes to
/// these codes so bindings are keyboard-layout independent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PhysicalKey(pub u32);

impl fmt::Debug for PhysicalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PhysicalKey({})", self.0)
    }
}

impl PhysicalKey {
    pub const A: Self = Self(1);
    pub const B: Self = Self(2);
    pub const C: Self = Self(3);
    pub const D: Self = Self(4);
    pub const E: Self = Self(5);
    pub const S: Self = Self(6);
    pub const W: Self = Self(7);
    pub const SPACE: Self = Self(8);
    pub const ENTER: Self = Self(9);
    pub const ESCAPE: Self = Self(10);
    pub const LEFT_SHIFT: Self = Self(11);
    pub const LEFT_CTRL: Self = Self(12);
    pub const UP: Self = Self(13);
    pub const DOWN: Self = Self(14);
    pub const LEFT: Self = Self(15);
    pub const RIGHT: Self = Self(16);
}

/// Pointer button bit indices (0 = primary, 1 = secondary, 2 = middle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PointerButton(pub u8);

impl PointerButton {
    pub const PRIMARY: Self = Self(0);
    pub const SECONDARY: Self = Self(1);
    pub const MIDDLE: Self = Self(2);

    pub const fn bit(self) -> u32 {
        1u32 << (self.0 as u32 & 31)
    }
}

/// Pointer state captured in an immutable input snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerSnapshot {
    pub id: PointerId,
    pub device: InputDeviceId,
    pub kind: PointerKind,
    pub position: [f32; 2],
    pub delta: [f32; 2],
    pub buttons: u32,
}

impl PointerSnapshot {
    pub fn has_button(&self, button: PointerButton) -> bool {
        self.buttons & button.bit() != 0
    }
}

/// A pointer stream started, implicitly or through an explicit begin event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerStart {
    pub pointer: PointerId,
    pub device: InputDeviceId,
    pub kind: PointerKind,
    pub position: [f32; 2],
}

/// A pointer stream ended or was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerEnd {
    pub pointer: PointerId,
    pub cancelled: bool,
}

/// Reason recorded when a pointer capture is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerCaptureReleaseReason {
    Explicit,
    OwnerRemoved,
    PointerEnded,
    PointerCancelled,
    FocusLost,
    DeviceRemoved,
}

/// Deterministic pointer capture ownership change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerCaptureChange {
    Acquired {
        pointer: PointerId,
        owner: InputRouteId,
    },
    Transferred {
        pointer: PointerId,
        from: InputRouteId,
        to: InputRouteId,
    },
    Released {
        pointer: PointerId,
        owner: InputRouteId,
        reason: PointerCaptureReleaseReason,
    },
}

/// Raw input fact handed to the input core by the platform layer.
///
/// Physical normalization (coordinates, DPI, capture) happens before events
/// enter this API; actions are evaluated by [`crate::InputSystem`] only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RawInputEvent {
    Key {
        device: InputDeviceId,
        key: PhysicalKey,
        pressed: bool,
        repeat: bool,
    },
    PointerBegin {
        pointer: PointerId,
        device: InputDeviceId,
        position: [f32; 2],
    },
    PointerMove {
        pointer: PointerId,
        device: InputDeviceId,
        position: [f32; 2],
        delta: [f32; 2],
    },
    PointerButton {
        pointer: PointerId,
        device: InputDeviceId,
        button: PointerButton,
        pressed: bool,
    },
    PointerEnd {
        pointer: PointerId,
        cancelled: bool,
    },
    FocusLost,
}

/// Hardware class of a registered input device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputDeviceKind {
    Keyboard,
    Mouse,
    Pen,
    Touchscreen,
    Gamepad,
    /// Device observed through raw events without explicit registration.
    Unknown,
}

/// Read-only description of one active input device instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    pub id: InputDeviceId,
    pub kind: InputDeviceKind,
    pub name: Option<String>,
    pub profile: Option<String>,
}

/// Session-scoped device registry.
///
/// Device IDs are allocated monotonically and never reused within a session.
/// Unregistered IDs are retained as retired tombstones so late raw events from
/// a disconnected device cannot revive it implicitly.
#[derive(Debug, Clone, Default)]
pub struct InputDeviceRegistry {
    next_id: u64,
    devices: BTreeMap<InputDeviceId, InputDeviceInfo>,
    retired: BTreeSet<InputDeviceId>,
}

impl InputDeviceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, kind: InputDeviceKind) -> InputDeviceId {
        self.register_details(kind, None, None)
    }

    pub fn register_details(
        &mut self,
        kind: InputDeviceKind,
        name: Option<String>,
        profile: Option<String>,
    ) -> InputDeviceId {
        let next = if self.next_id == 0 { 1 } else { self.next_id };
        let id = InputDeviceId(next);
        self.next_id = next.saturating_add(1);
        self.devices.insert(
            id,
            InputDeviceInfo {
                id,
                kind,
                name,
                profile,
            },
        );
        id
    }

    pub fn unregister(&mut self, id: InputDeviceId) -> Option<InputDeviceInfo> {
        let removed = self.devices.remove(&id)?;
        self.retired.insert(id);
        Some(removed)
    }

    pub fn get(&self, id: InputDeviceId) -> Option<&InputDeviceInfo> {
        self.devices.get(&id)
    }

    pub fn contains(&self, id: InputDeviceId) -> bool {
        self.devices.contains_key(&id)
    }

    pub fn is_retired(&self, id: InputDeviceId) -> bool {
        self.retired.contains(&id)
    }

    pub fn devices(&self) -> impl Iterator<Item = &InputDeviceInfo> {
        self.devices.values()
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Observe a keyboard event source, auto-registering unknown devices.
    pub(crate) fn observe_key(&mut self, id: InputDeviceId) -> bool {
        if let Some(info) = self.devices.get_mut(&id) {
            return match info.kind {
                InputDeviceKind::Keyboard => true,
                InputDeviceKind::Unknown => {
                    info.kind = InputDeviceKind::Keyboard;
                    true
                }
                _ => false,
            };
        }
        if self.retired.contains(&id) {
            return false;
        }
        self.devices.insert(
            id,
            InputDeviceInfo {
                id,
                kind: InputDeviceKind::Keyboard,
                name: None,
                profile: None,
            },
        );
        true
    }

    /// Observe a pointer event source and report its pointer category.
    pub(crate) fn observe_pointer(&mut self, id: InputDeviceId) -> Option<PointerKind> {
        if let Some(info) = self.devices.get_mut(&id) {
            return match info.kind {
                InputDeviceKind::Mouse => Some(PointerKind::Mouse),
                InputDeviceKind::Pen => Some(PointerKind::Pen),
                InputDeviceKind::Touchscreen => Some(PointerKind::Touch),
                InputDeviceKind::Unknown => {
                    info.kind = InputDeviceKind::Mouse;
                    Some(PointerKind::Mouse)
                }
                InputDeviceKind::Keyboard | InputDeviceKind::Gamepad => None,
            };
        }
        if self.retired.contains(&id) {
            return None;
        }
        self.devices.insert(
            id,
            InputDeviceInfo {
                id,
                kind: InputDeviceKind::Mouse,
                name: None,
                profile: None,
            },
        );
        Some(PointerKind::Mouse)
    }
}
