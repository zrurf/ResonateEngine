//! Deterministic input core: device state, action mapping, and snapshots.
//!
//! Platform backends translate native input into [`RawInputEvent`] values.
//! Simulation and UI consume immutable [`InputSnapshot`] (frame domain) and
//! [`FixedInputSnapshot`] (fixed-step domain) values; this crate does not call
//! OS APIs or evaluate wall-clock time.

mod action;
mod device;
mod document;
mod system;

pub use action::{
    ActionContext, ActionDef, ActionId, ActionMap, ActionShape, ActionValue, Binding,
    BindingSource, ContextId, InputDomain,
};
pub use device::{
    InputDeviceId, InputDeviceInfo, InputDeviceKind, InputDeviceRegistry, InputRouteId,
    PhysicalKey, PointerButton, PointerCaptureChange, PointerCaptureReleaseReason, PointerEnd,
    PointerId, PointerKind, PointerSnapshot, PointerStart, RawInputEvent,
};
pub use document::{
    ActionDecl, ContextDecl, InputDocument, InputDocumentError, parse_input_document,
};
pub use system::{
    ActionState, FixedInputEdge, FixedInputSnapshot, InputError, InputSnapshot, InputSystem,
};
