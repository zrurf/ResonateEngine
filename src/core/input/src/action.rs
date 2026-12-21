use std::collections::BTreeSet;

use crate::{InputError, PhysicalKey, PointerButton, PointerSnapshot};

/// Stable action identifier (independent of display name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActionId(pub u64);

/// Stable mapping-context identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId(pub u64);

/// Consumption time domain of an action context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputDomain {
    Frame,
    Fixed,
}

/// Value shape of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionShape {
    Bool,
    Axis1D,
    Axis2D,
    Axis3D,
}

impl ActionShape {
    pub const fn component_count(self) -> usize {
        match self {
            Self::Bool | Self::Axis1D => 1,
            Self::Axis2D => 2,
            Self::Axis3D => 3,
        }
    }
}

/// Typed action value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ActionValue {
    Bool(bool),
    Axis1(f32),
    Axis2([f32; 2]),
    Axis3([f32; 3]),
}

impl ActionValue {
    pub const fn zero(shape: ActionShape) -> Self {
        match shape {
            ActionShape::Bool => Self::Bool(false),
            ActionShape::Axis1D => Self::Axis1(0.0),
            ActionShape::Axis2D => Self::Axis2([0.0, 0.0]),
            ActionShape::Axis3D => Self::Axis3([0.0, 0.0, 0.0]),
        }
    }

    pub fn is_active(self) -> bool {
        match self {
            Self::Bool(value) => value,
            Self::Axis1(value) => value != 0.0,
            Self::Axis2(values) => values[0] != 0.0 || values[1] != 0.0,
            Self::Axis3(values) => values[0] != 0.0 || values[1] != 0.0 || values[2] != 0.0,
        }
    }
}

/// Hardware-independent control source of a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingSource {
    Key(PhysicalKey),
    /// Composite 1D key axis: negative key gives -1, positive key gives +1.
    KeyAxis {
        negative: PhysicalKey,
        positive: PhysicalKey,
    },
    PointerButton(PointerButton),
}

impl BindingSource {
    pub(crate) fn keys(self, output: &mut BTreeSet<PhysicalKey>) {
        match self {
            Self::Key(key) => {
                output.insert(key);
            }
            Self::KeyAxis { negative, positive } => {
                output.insert(negative);
                output.insert(positive);
            }
            Self::PointerButton(_) => {}
        }
    }

    pub(crate) fn button(self) -> Option<PointerButton> {
        match self {
            Self::PointerButton(button) => Some(button),
            Self::Key(_) | Self::KeyAxis { .. } => None,
        }
    }
}

/// One binding from a physical control to a component of an action value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Binding {
    pub source: BindingSource,
    /// Component index within the action shape (0 for Bool/Axis1D).
    pub component: u8,
    pub scale: f32,
    pub invert: bool,
}

impl Binding {
    pub fn key(key: PhysicalKey) -> Self {
        Self {
            source: BindingSource::Key(key),
            component: 0,
            scale: 1.0,
            invert: false,
        }
    }

    pub fn key_axis(negative: PhysicalKey, positive: PhysicalKey) -> Self {
        Self {
            source: BindingSource::KeyAxis { negative, positive },
            component: 0,
            scale: 1.0,
            invert: false,
        }
    }

    pub fn pointer_button(button: PointerButton) -> Self {
        Self {
            source: BindingSource::PointerButton(button),
            component: 0,
            scale: 1.0,
            invert: false,
        }
    }

    pub fn with_component(mut self, component: u8) -> Self {
        self.component = component;
        self
    }

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    pub fn inverted(mut self) -> Self {
        self.invert = true;
        self
    }
}

/// Action declaration inside a mapping context.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionDef {
    pub id: ActionId,
    pub shape: ActionShape,
    pub bindings: Vec<Binding>,
}

impl ActionDef {
    pub fn new(id: ActionId, shape: ActionShape, bindings: Vec<Binding>) -> Self {
        Self {
            id,
            shape,
            bindings,
        }
    }
}

/// Context priority, consumption domain marker, and actions.
///
/// Higher `priority` contexts win control conflicts; equal priority ties are
/// resolved by ascending [`ContextId`].
#[derive(Debug, Clone, PartialEq)]
pub struct ActionContext {
    pub id: ContextId,
    pub priority: i32,
    pub domain: InputDomain,
    pub pass_through: bool,
    pub active: bool,
    pub actions: Vec<ActionDef>,
}

impl ActionContext {
    pub fn new(id: ContextId, priority: i32, actions: Vec<ActionDef>) -> Self {
        Self {
            id,
            priority,
            domain: InputDomain::Frame,
            pass_through: false,
            active: true,
            actions,
        }
    }

    pub fn in_domain(mut self, domain: InputDomain) -> Self {
        self.domain = domain;
        self
    }

    pub fn pass_through(mut self) -> Self {
        self.pass_through = true;
        self
    }

    pub fn inactive(mut self) -> Self {
        self.active = false;
        self
    }
}

/// Deterministic action/context table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionMap {
    contexts: Vec<ActionContext>,
}

impl ActionMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_context(&mut self, context: ActionContext) -> Result<(), InputError> {
        if self
            .contexts
            .iter()
            .any(|existing| existing.id == context.id)
        {
            return Err(InputError::DuplicateContext(context.id));
        }
        let mut seen_actions = BTreeSet::new();
        for action in &context.actions {
            if !seen_actions.insert(action.id) {
                return Err(InputError::DuplicateAction {
                    context: context.id,
                    action: action.id,
                });
            }
            let components = action.shape.component_count();
            for binding in &action.bindings {
                if !binding.scale.is_finite() {
                    return Err(InputError::InvalidBinding {
                        action: action.id,
                        reason: "scale must be finite".to_string(),
                    });
                }
                if binding.component as usize >= components {
                    return Err(InputError::InvalidBinding {
                        action: action.id,
                        reason: format!(
                            "component {} is out of range for {:?}",
                            binding.component, action.shape
                        ),
                    });
                }
                if let BindingSource::KeyAxis { negative, positive } = binding.source
                    && negative == positive
                {
                    return Err(InputError::InvalidBinding {
                        action: action.id,
                        reason: "key axis requires two distinct keys".to_string(),
                    });
                }
                if let BindingSource::PointerButton(button) = binding.source
                    && button.0 >= 32
                {
                    return Err(InputError::InvalidBinding {
                        action: action.id,
                        reason: "pointer button index must be below 32".to_string(),
                    });
                }
            }
        }
        self.contexts.push(context);
        Ok(())
    }

    pub fn contexts(&self) -> &[ActionContext] {
        &self.contexts
    }

    pub fn set_context_active(&mut self, id: ContextId, active: bool) -> bool {
        match self.contexts.iter_mut().find(|context| context.id == id) {
            Some(context) => {
                context.active = active;
                true
            }
            None => false,
        }
    }

    pub(crate) fn evaluate(
        &self,
        domain: InputDomain,
        pressed_keys: &BTreeSet<PhysicalKey>,
        pointers: &[PointerSnapshot],
        edges: &EdgeState<'_>,
    ) -> Vec<EvaluatedAction> {
        let mut active_contexts: Vec<&ActionContext> = self
            .contexts
            .iter()
            .filter(|context| context.active && context.domain == domain)
            .collect();
        active_contexts.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.id.cmp(&right.id))
        });

        let mut claimed_keys = BTreeSet::new();
        let mut claimed_buttons = BTreeSet::new();
        let mut results = Vec::new();
        for context in active_contexts {
            for action in &context.actions {
                let mut components = [0.0f32; 3];
                let mut pressed_edge = false;
                let mut released_edge = false;
                for binding in &action.bindings {
                    if binding_is_claimed(binding.source, &claimed_keys, &claimed_buttons) {
                        continue;
                    }
                    let raw = control_value(binding.source, pressed_keys, pointers);
                    let value = raw * binding.scale * if binding.invert { -1.0 } else { 1.0 };
                    let component = binding.component as usize;
                    if value.abs() > components[component].abs() {
                        components[component] = value;
                    }
                    let (pressed, released) = binding_edges(binding.source, edges);
                    pressed_edge |= pressed;
                    released_edge |= released;
                }
                let value = match action.shape {
                    ActionShape::Bool => ActionValue::Bool(components[0] != 0.0),
                    ActionShape::Axis1D => ActionValue::Axis1(components[0]),
                    ActionShape::Axis2D => ActionValue::Axis2([components[0], components[1]]),
                    ActionShape::Axis3D => {
                        ActionValue::Axis3([components[0], components[1], components[2]])
                    }
                };
                results.push(EvaluatedAction {
                    id: action.id,
                    shape: action.shape,
                    value,
                    pressed_edge,
                    released_edge,
                });
            }
            if !context.pass_through {
                for action in &context.actions {
                    for binding in &action.bindings {
                        binding.source.keys(&mut claimed_keys);
                        if let Some(button) = binding.source.button() {
                            claimed_buttons.insert(button.0);
                        }
                    }
                }
            }
        }
        results
    }
}

pub(crate) struct EdgeState<'a> {
    pub pressed_keys: &'a BTreeSet<PhysicalKey>,
    pub released_keys: &'a BTreeSet<PhysicalKey>,
    pub pressed_buttons: &'a BTreeSet<u8>,
    pub released_buttons: &'a BTreeSet<u8>,
}

pub(crate) struct EvaluatedAction {
    pub id: ActionId,
    pub shape: ActionShape,
    pub value: ActionValue,
    pub pressed_edge: bool,
    pub released_edge: bool,
}

fn binding_edges(source: BindingSource, edges: &EdgeState<'_>) -> (bool, bool) {
    match source {
        BindingSource::Key(key) => (
            edges.pressed_keys.contains(&key),
            edges.released_keys.contains(&key),
        ),
        BindingSource::KeyAxis { negative, positive } => (
            edges.pressed_keys.contains(&negative) || edges.pressed_keys.contains(&positive),
            edges.released_keys.contains(&negative) || edges.released_keys.contains(&positive),
        ),
        BindingSource::PointerButton(button) => (
            edges.pressed_buttons.contains(&button.0),
            edges.released_buttons.contains(&button.0),
        ),
    }
}

fn binding_is_claimed(
    source: BindingSource,
    claimed_keys: &BTreeSet<PhysicalKey>,
    claimed_buttons: &BTreeSet<u8>,
) -> bool {
    let mut keys = BTreeSet::new();
    source.keys(&mut keys);
    if keys.iter().any(|key| claimed_keys.contains(key)) {
        return true;
    }
    source
        .button()
        .is_some_and(|button| claimed_buttons.contains(&button.0))
}

fn control_value(
    source: BindingSource,
    pressed_keys: &BTreeSet<PhysicalKey>,
    pointers: &[PointerSnapshot],
) -> f32 {
    match source {
        BindingSource::Key(key) => {
            if pressed_keys.contains(&key) {
                1.0
            } else {
                0.0
            }
        }
        BindingSource::KeyAxis { negative, positive } => {
            let positive = if pressed_keys.contains(&positive) {
                1.0
            } else {
                0.0
            };
            let negative = if pressed_keys.contains(&negative) {
                1.0
            } else {
                0.0
            };
            positive - negative
        }
        BindingSource::PointerButton(button) => {
            if pointers.iter().any(|pointer| pointer.has_button(button)) {
                1.0
            } else {
                0.0
            }
        }
    }
}
