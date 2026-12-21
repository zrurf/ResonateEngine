use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::action::{ActionMap, EdgeState, EvaluatedAction, InputDomain};
use crate::device::{
    InputDeviceId, InputDeviceKind, InputDeviceRegistry, InputRouteId, PhysicalKey,
    PointerCaptureChange, PointerCaptureReleaseReason, PointerEnd, PointerId, PointerKind,
    PointerSnapshot, PointerStart, RawInputEvent,
};
use crate::{ActionContext, ActionId, ActionShape, ActionValue, ContextId};

/// Errors returned while building input action/context tables.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputError {
    #[error("duplicate input context {0:?}")]
    DuplicateContext(ContextId),
    #[error("duplicate action {action:?} in context {context:?}")]
    DuplicateAction {
        context: ContextId,
        action: ActionId,
    },
    #[error("invalid binding for action {action:?}: {reason}")]
    InvalidBinding { action: ActionId, reason: String },
    #[error("unknown input device {0:?}")]
    UnknownDevice(InputDeviceId),
    #[error("unknown active pointer {0:?}")]
    UnknownPointer(PointerId),
}

#[derive(Debug, Clone, Copy)]
struct PreviousAction {
    shape: ActionShape,
    active: bool,
}

/// Evaluated action state in an immutable snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActionState {
    pub action: ActionId,
    pub shape: ActionShape,
    pub value: ActionValue,
    pub active: bool,
    pub just_pressed: bool,
    pub just_released: bool,
}

/// Immutable frame-domain input snapshot produced at a frame boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct InputSnapshot {
    pub frame: u64,
    pub pressed_keys: BTreeSet<PhysicalKey>,
    pub just_pressed_keys: BTreeSet<PhysicalKey>,
    pub just_released_keys: BTreeSet<PhysicalKey>,
    pub repeated_keys: BTreeSet<PhysicalKey>,
    pub pointers: BTreeMap<PointerId, PointerSnapshot>,
    pub primary_pointers: BTreeMap<PointerKind, PointerId>,
    pub started_pointers: Vec<PointerStart>,
    pub ended_pointers: Vec<PointerEnd>,
    pub pointer_captures: BTreeMap<PointerId, InputRouteId>,
    pub capture_changes: Vec<PointerCaptureChange>,
    pub actions: BTreeMap<ActionId, ActionState>,
}

impl InputSnapshot {
    pub fn action(&self, id: ActionId) -> Option<&ActionState> {
        self.actions.get(&id)
    }

    pub fn capture_owner(&self, pointer: PointerId) -> Option<InputRouteId> {
        self.pointer_captures.get(&pointer).copied()
    }
}

/// Ordered transition recorded for fixed-step consumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedInputEdge {
    KeyDown(PhysicalKey),
    KeyUp(PhysicalKey),
    PointerBegin {
        pointer: PointerId,
        device: InputDeviceId,
    },
    PointerButtonDown {
        pointer: PointerId,
        button: u8,
    },
    PointerButtonUp {
        pointer: PointerId,
        button: u8,
    },
    PointerEnd {
        pointer: PointerId,
        cancelled: bool,
    },
}

/// Immutable fixed-step input snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct FixedInputSnapshot {
    pub tick_id: u64,
    pub pressed_keys: BTreeSet<PhysicalKey>,
    pub just_pressed_keys: BTreeSet<PhysicalKey>,
    pub just_released_keys: BTreeSet<PhysicalKey>,
    pub pointers: BTreeMap<PointerId, PointerSnapshot>,
    pub edges: Vec<FixedInputEdge>,
    pub actions: BTreeMap<ActionId, ActionState>,
}

impl FixedInputSnapshot {
    pub fn action(&self, id: ActionId) -> Option<&ActionState> {
        self.actions.get(&id)
    }
}

/// Deterministic input core aggregating raw events into frame and fixed snapshots.
pub struct InputSystem {
    frame: u64,
    pressed_keys: BTreeSet<PhysicalKey>,
    just_pressed_keys: BTreeSet<PhysicalKey>,
    just_released_keys: BTreeSet<PhysicalKey>,
    repeated_keys: BTreeSet<PhysicalKey>,
    just_pressed_buttons: BTreeSet<u8>,
    just_released_buttons: BTreeSet<u8>,
    fixed_edges: Vec<FixedInputEdge>,
    pointers: BTreeMap<PointerId, PointerSnapshot>,
    pointer_order: Vec<PointerId>,
    started_pointers: Vec<PointerStart>,
    ended_pointers: Vec<PointerEnd>,
    pointer_captures: BTreeMap<PointerId, InputRouteId>,
    capture_changes: Vec<PointerCaptureChange>,
    devices: InputDeviceRegistry,
    key_sources: BTreeMap<PhysicalKey, BTreeSet<InputDeviceId>>,
    action_map: ActionMap,
    previous_actions: BTreeMap<ActionId, PreviousAction>,
    previous_fixed_actions: BTreeMap<ActionId, PreviousAction>,
}

impl std::fmt::Debug for InputSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputSystem")
            .field("frame", &self.frame)
            .field("pressed_keys", &self.pressed_keys.len())
            .field("pointers", &self.pointers.len())
            .field("devices", &self.devices.len())
            .field("contexts", &self.action_map.contexts().len())
            .finish()
    }
}

impl Default for InputSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl InputSystem {
    pub fn new() -> Self {
        Self {
            frame: 0,
            pressed_keys: BTreeSet::new(),
            just_pressed_keys: BTreeSet::new(),
            just_released_keys: BTreeSet::new(),
            repeated_keys: BTreeSet::new(),
            just_pressed_buttons: BTreeSet::new(),
            just_released_buttons: BTreeSet::new(),
            fixed_edges: Vec::new(),
            pointers: BTreeMap::new(),
            pointer_order: Vec::new(),
            started_pointers: Vec::new(),
            ended_pointers: Vec::new(),
            pointer_captures: BTreeMap::new(),
            capture_changes: Vec::new(),
            devices: InputDeviceRegistry::new(),
            key_sources: BTreeMap::new(),
            action_map: ActionMap::new(),
            previous_actions: BTreeMap::new(),
            previous_fixed_actions: BTreeMap::new(),
        }
    }

    pub fn action_map(&self) -> &ActionMap {
        &self.action_map
    }

    pub fn action_map_mut(&mut self) -> &mut ActionMap {
        &mut self.action_map
    }

    /// Atomically replace the action table while keeping previous action state.
    ///
    /// Actions that were active in the old table but are absent or inactive in
    /// the new one receive one synthetic release edge in their consumption
    /// domain on the next snapshot.
    pub fn replace_action_map(&mut self, action_map: ActionMap) {
        self.action_map = action_map;
    }

    pub fn add_context(&mut self, context: ActionContext) -> Result<(), InputError> {
        self.action_map.add_context(context)
    }

    pub fn frame_number(&self) -> u64 {
        self.frame
    }

    pub fn device_registry(&self) -> &InputDeviceRegistry {
        &self.devices
    }

    /// Register a new device instance; IDs are never reused within a session.
    pub fn register_device(&mut self, kind: InputDeviceKind) -> InputDeviceId {
        self.devices.register(kind)
    }

    pub fn register_device_details(
        &mut self,
        kind: InputDeviceKind,
        name: Option<String>,
        profile: Option<String>,
    ) -> InputDeviceId {
        self.devices.register_details(kind, name, profile)
    }

    /// Unregister a device and cancel keys and pointer streams owned by it.
    pub fn unregister_device(&mut self, device: InputDeviceId) -> Result<(), InputError> {
        if self.devices.unregister(device).is_none() {
            return Err(InputError::UnknownDevice(device));
        }
        let mut released_keys = Vec::new();
        for (key, sources) in &mut self.key_sources {
            if sources.remove(&device) && sources.is_empty() {
                released_keys.push(*key);
            }
        }
        for key in released_keys {
            self.key_sources.remove(&key);
            if self.pressed_keys.remove(&key) {
                self.just_released_keys.insert(key);
                self.fixed_edges.push(FixedInputEdge::KeyUp(key));
            }
            self.repeated_keys.remove(&key);
        }
        let cancelled: Vec<PointerId> = self
            .pointers
            .iter()
            .filter(|(_, pointer)| pointer.device == device)
            .map(|(id, _)| *id)
            .collect();
        for pointer in cancelled {
            if let Some(ended) = self.pointers.remove(&pointer) {
                self.pointer_order.retain(|active| *active != pointer);
                self.release_capture(pointer, PointerCaptureReleaseReason::DeviceRemoved);
                self.push_pointer_button_releases(ended);
                self.ended_pointers.push(PointerEnd {
                    pointer,
                    cancelled: true,
                });
                self.fixed_edges.push(FixedInputEdge::PointerEnd {
                    pointer,
                    cancelled: true,
                });
            }
        }
        Ok(())
    }

    /// Acquire or transfer pointer capture for an active pointer.
    pub fn capture_pointer(
        &mut self,
        pointer: PointerId,
        owner: InputRouteId,
    ) -> Result<(), InputError> {
        if !self.pointers.contains_key(&pointer) {
            return Err(InputError::UnknownPointer(pointer));
        }
        match self.pointer_captures.get(&pointer).copied() {
            Some(current) if current == owner => {}
            Some(current) => {
                self.pointer_captures.insert(pointer, owner);
                self.capture_changes
                    .push(PointerCaptureChange::Transferred {
                        pointer,
                        from: current,
                        to: owner,
                    });
            }
            None => {
                self.pointer_captures.insert(pointer, owner);
                self.capture_changes
                    .push(PointerCaptureChange::Acquired { pointer, owner });
            }
        }
        Ok(())
    }

    /// Release any capture on `pointer` and return the previous owner.
    pub fn release_pointer_capture(&mut self, pointer: PointerId) -> Option<InputRouteId> {
        let owner = self.pointer_captures.remove(&pointer)?;
        self.capture_changes.push(PointerCaptureChange::Released {
            pointer,
            owner,
            reason: PointerCaptureReleaseReason::Explicit,
        });
        Some(owner)
    }

    /// Release all captures owned by `owner`, returning released pointers in order.
    pub fn release_captures_for_owner(&mut self, owner: InputRouteId) -> Vec<PointerId> {
        let pointers: Vec<PointerId> = self
            .pointer_captures
            .iter()
            .filter(|(_, current)| **current == owner)
            .map(|(pointer, _)| *pointer)
            .collect();
        for &pointer in &pointers {
            self.pointer_captures.remove(&pointer);
            self.capture_changes.push(PointerCaptureChange::Released {
                pointer,
                owner,
                reason: PointerCaptureReleaseReason::OwnerRemoved,
            });
        }
        pointers
    }

    pub fn pointer_capture(&self, pointer: PointerId) -> Option<InputRouteId> {
        self.pointer_captures.get(&pointer).copied()
    }

    pub fn handle_event(&mut self, event: RawInputEvent) {
        match event {
            RawInputEvent::Key {
                device,
                key,
                pressed,
                repeat,
            } => {
                if !self.devices.observe_key(device) {
                    return;
                }
                if pressed {
                    let was_pressed = self.pressed_keys.contains(&key);
                    self.key_sources.entry(key).or_default().insert(device);
                    if was_pressed {
                        if repeat {
                            self.repeated_keys.insert(key);
                        }
                    } else {
                        self.pressed_keys.insert(key);
                        self.just_pressed_keys.insert(key);
                        self.fixed_edges.push(FixedInputEdge::KeyDown(key));
                    }
                } else {
                    let Some(sources) = self.key_sources.get_mut(&key) else {
                        return;
                    };
                    sources.remove(&device);
                    if !sources.is_empty() {
                        self.repeated_keys.remove(&key);
                        return;
                    }
                    self.key_sources.remove(&key);
                    if self.pressed_keys.remove(&key) {
                        self.just_released_keys.insert(key);
                        self.fixed_edges.push(FixedInputEdge::KeyUp(key));
                    }
                    self.repeated_keys.remove(&key);
                }
            }
            RawInputEvent::PointerBegin {
                pointer,
                device,
                position,
            } => {
                if !position.iter().all(|value| value.is_finite()) {
                    return;
                }
                if let Some(existing) = self.pointers.get_mut(&pointer) {
                    if existing.device == device {
                        existing.position = position;
                    }
                    return;
                }
                let Some(kind) = self.devices.observe_pointer(device) else {
                    return;
                };
                self.begin_pointer(pointer, device, kind, position);
            }
            RawInputEvent::PointerMove {
                pointer,
                device,
                position,
                delta,
            } => {
                if !position.iter().all(|value| value.is_finite())
                    || !delta.iter().all(|value| value.is_finite())
                {
                    return;
                }
                let start_kind = match self.pointers.get(&pointer) {
                    Some(existing) => {
                        if existing.device != device {
                            return;
                        }
                        None
                    }
                    None => {
                        let Some(kind) = self.devices.observe_pointer(device) else {
                            return;
                        };
                        Some(kind)
                    }
                };
                if let Some(kind) = start_kind {
                    self.begin_pointer(pointer, device, kind, position);
                }
                let Some(entry) = self.pointers.get_mut(&pointer) else {
                    return;
                };
                entry.position = position;
                entry.delta[0] += delta[0];
                entry.delta[1] += delta[1];
            }
            RawInputEvent::PointerButton {
                pointer,
                device,
                button,
                pressed,
            } => {
                if button.0 >= 32 {
                    return;
                }
                let start_kind = match self.pointers.get(&pointer) {
                    Some(existing) => {
                        if existing.device != device {
                            return;
                        }
                        None
                    }
                    None => {
                        let Some(kind) = self.devices.observe_pointer(device) else {
                            return;
                        };
                        Some(kind)
                    }
                };
                if let Some(kind) = start_kind {
                    self.begin_pointer(pointer, device, kind, [0.0, 0.0]);
                }
                let Some(entry) = self.pointers.get_mut(&pointer) else {
                    return;
                };
                let bit = button.bit();
                let was_pressed = entry.buttons & bit != 0;
                if pressed {
                    entry.buttons |= bit;
                } else {
                    entry.buttons &= !bit;
                }
                if pressed && !was_pressed {
                    self.just_pressed_buttons.insert(button.0);
                    self.fixed_edges.push(FixedInputEdge::PointerButtonDown {
                        pointer,
                        button: button.0,
                    });
                } else if !pressed && was_pressed {
                    self.just_released_buttons.insert(button.0);
                    self.fixed_edges.push(FixedInputEdge::PointerButtonUp {
                        pointer,
                        button: button.0,
                    });
                }
            }
            RawInputEvent::PointerEnd { pointer, cancelled } => {
                if let Some(ended) = self.pointers.remove(&pointer) {
                    self.pointer_order.retain(|active| *active != pointer);
                    self.release_capture(
                        pointer,
                        if cancelled {
                            PointerCaptureReleaseReason::PointerCancelled
                        } else {
                            PointerCaptureReleaseReason::PointerEnded
                        },
                    );
                    self.push_pointer_button_releases(ended);
                    self.ended_pointers.push(PointerEnd { pointer, cancelled });
                    self.fixed_edges
                        .push(FixedInputEdge::PointerEnd { pointer, cancelled });
                }
            }
            RawInputEvent::FocusLost => {
                for key in std::mem::take(&mut self.pressed_keys) {
                    self.just_released_keys.insert(key);
                    self.fixed_edges.push(FixedInputEdge::KeyUp(key));
                }
                self.key_sources.clear();
                self.repeated_keys.clear();
                self.just_pressed_buttons.clear();
                self.pointer_order.clear();
                for (_, pointer) in std::mem::take(&mut self.pointers) {
                    self.release_capture(pointer.id, PointerCaptureReleaseReason::FocusLost);
                    self.push_pointer_button_releases(pointer);
                    self.ended_pointers.push(PointerEnd {
                        pointer: pointer.id,
                        cancelled: true,
                    });
                    self.fixed_edges.push(FixedInputEdge::PointerEnd {
                        pointer: pointer.id,
                        cancelled: true,
                    });
                }
            }
        }
    }

    /// First active pointer of a kind, in stream-start order.
    pub fn primary_pointer(&self, kind: PointerKind) -> Option<PointerId> {
        self.pointer_order.iter().copied().find(|pointer| {
            self.pointers
                .get(pointer)
                .is_some_and(|snapshot| snapshot.kind == kind)
        })
    }

    fn primary_pointers(&self) -> BTreeMap<PointerKind, PointerId> {
        let mut primary = BTreeMap::new();
        for &pointer in &self.pointer_order {
            if let Some(snapshot) = self.pointers.get(&pointer) {
                primary.entry(snapshot.kind).or_insert(pointer);
            }
        }
        primary
    }

    fn begin_pointer(
        &mut self,
        pointer: PointerId,
        device: InputDeviceId,
        kind: PointerKind,
        position: [f32; 2],
    ) {
        self.pointer_order.push(pointer);
        self.pointers.insert(
            pointer,
            PointerSnapshot {
                id: pointer,
                device,
                kind,
                position,
                delta: [0.0, 0.0],
                buttons: 0,
            },
        );
        self.started_pointers.push(PointerStart {
            pointer,
            device,
            kind,
            position,
        });
        self.fixed_edges
            .push(FixedInputEdge::PointerBegin { pointer, device });
    }

    fn release_capture(&mut self, pointer: PointerId, reason: PointerCaptureReleaseReason) {
        if let Some(owner) = self.pointer_captures.remove(&pointer) {
            self.capture_changes.push(PointerCaptureChange::Released {
                pointer,
                owner,
                reason,
            });
        }
    }

    fn push_pointer_button_releases(&mut self, pointer: PointerSnapshot) {
        for button in 0..32u8 {
            if pointer.buttons & (1u32 << button) != 0 {
                self.just_released_buttons.insert(button);
                self.fixed_edges.push(FixedInputEdge::PointerButtonUp {
                    pointer: pointer.id,
                    button,
                });
            }
        }
    }

    /// Build the immutable frame snapshot for the next frame and reset frame edges.
    ///
    /// Fixed-step pending edges are retained until [`Self::advance_fixed_step`].
    pub fn advance_frame(&mut self) -> InputSnapshot {
        self.frame = self.frame.saturating_add(1);
        let pointers: Vec<PointerSnapshot> = self.pointers.values().copied().collect();
        let evaluated = self.action_map.evaluate(
            InputDomain::Frame,
            &self.pressed_keys,
            &pointers,
            &EdgeState {
                pressed_keys: &self.just_pressed_keys,
                released_keys: &self.just_released_keys,
                pressed_buttons: &self.just_pressed_buttons,
                released_buttons: &self.just_released_buttons,
            },
        );
        let actions = build_actions(evaluated, &mut self.previous_actions);

        let snapshot = InputSnapshot {
            frame: self.frame,
            pressed_keys: self.pressed_keys.clone(),
            just_pressed_keys: self.just_pressed_keys.clone(),
            just_released_keys: self.just_released_keys.clone(),
            repeated_keys: self.repeated_keys.clone(),
            pointers: self.pointers.clone(),
            primary_pointers: self.primary_pointers(),
            started_pointers: self.started_pointers.clone(),
            ended_pointers: self.ended_pointers.clone(),
            pointer_captures: self.pointer_captures.clone(),
            capture_changes: self.capture_changes.clone(),
            actions,
        };
        self.just_pressed_keys.clear();
        self.just_released_keys.clear();
        self.repeated_keys.clear();
        self.just_pressed_buttons.clear();
        self.just_released_buttons.clear();
        self.started_pointers.clear();
        self.ended_pointers.clear();
        self.capture_changes.clear();
        for pointer in self.pointers.values_mut() {
            pointer.delta = [0.0, 0.0];
        }
        snapshot
    }

    /// Discard accumulated fixed-step transitions and make current state the baseline.
    ///
    /// Used at pause/resume boundaries so input arriving while fixed simulation is
    /// paused is neither queued nor delivered as edges when simulation resumes.
    pub fn discard_fixed_pending_and_sync_baseline(&mut self) {
        self.fixed_edges.clear();
        let pointers: Vec<PointerSnapshot> = self.pointers.values().copied().collect();
        let empty_keys = BTreeSet::new();
        let empty_buttons = BTreeSet::new();
        let evaluated = self.action_map.evaluate(
            InputDomain::Fixed,
            &self.pressed_keys,
            &pointers,
            &EdgeState {
                pressed_keys: &empty_keys,
                released_keys: &empty_keys,
                pressed_buttons: &empty_buttons,
                released_buttons: &empty_buttons,
            },
        );
        self.previous_fixed_actions = evaluated
            .into_iter()
            .map(|item| {
                (
                    item.id,
                    PreviousAction {
                        shape: item.shape,
                        active: item.value.is_active(),
                    },
                )
            })
            .collect();
    }

    /// Consume accumulated transitions into one fixed-step snapshot.
    pub fn advance_fixed_step(&mut self, tick_id: u64) -> FixedInputSnapshot {
        let edges = std::mem::take(&mut self.fixed_edges);
        let mut just_pressed_keys = BTreeSet::new();
        let mut just_released_keys = BTreeSet::new();
        let mut pressed_buttons = BTreeSet::new();
        let mut released_buttons = BTreeSet::new();
        for edge in &edges {
            match *edge {
                FixedInputEdge::KeyDown(key) => {
                    just_pressed_keys.insert(key);
                }
                FixedInputEdge::KeyUp(key) => {
                    just_released_keys.insert(key);
                }
                FixedInputEdge::PointerBegin { .. } => {}
                FixedInputEdge::PointerButtonDown { button, .. } => {
                    pressed_buttons.insert(button);
                }
                FixedInputEdge::PointerButtonUp { button, .. } => {
                    released_buttons.insert(button);
                }
                FixedInputEdge::PointerEnd { .. } => {}
            }
        }
        let pointers: Vec<PointerSnapshot> = self.pointers.values().copied().collect();
        let evaluated = self.action_map.evaluate(
            InputDomain::Fixed,
            &self.pressed_keys,
            &pointers,
            &EdgeState {
                pressed_keys: &just_pressed_keys,
                released_keys: &just_released_keys,
                pressed_buttons: &pressed_buttons,
                released_buttons: &released_buttons,
            },
        );
        let actions = build_actions(evaluated, &mut self.previous_fixed_actions);
        FixedInputSnapshot {
            tick_id,
            pressed_keys: self.pressed_keys.clone(),
            just_pressed_keys,
            just_released_keys,
            pointers: self.pointers.clone(),
            edges,
            actions,
        }
    }
}

fn build_actions(
    evaluated: Vec<EvaluatedAction>,
    previous: &mut BTreeMap<ActionId, PreviousAction>,
) -> BTreeMap<ActionId, ActionState> {
    let mut actions = BTreeMap::new();
    for item in evaluated {
        if actions.contains_key(&item.id) {
            continue;
        }
        let active = item.value.is_active();
        let was_active = previous
            .get(&item.id)
            .map(|previous| previous.active)
            .unwrap_or(false);
        actions.insert(
            item.id,
            ActionState {
                action: item.id,
                shape: item.shape,
                value: item.value,
                active,
                just_pressed: item.pressed_edge || (active && !was_active),
                just_released: item.released_edge || (!active && was_active),
            },
        );
    }
    for (action_id, previous) in previous.iter() {
        if previous.active && !actions.contains_key(action_id) {
            actions.insert(
                *action_id,
                ActionState {
                    action: *action_id,
                    shape: previous.shape,
                    value: ActionValue::zero(previous.shape),
                    active: false,
                    just_pressed: false,
                    just_released: true,
                },
            );
        }
    }
    *previous = actions
        .iter()
        .map(|(action_id, state)| {
            (
                *action_id,
                PreviousAction {
                    shape: state.shape,
                    active: state.active,
                },
            )
        })
        .collect();
    actions
}
