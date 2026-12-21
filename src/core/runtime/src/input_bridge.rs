//! Adapter from platform events to the deterministic input core.

use std::collections::BTreeMap;
use std::sync::Arc;

use resonate_input::{
    ActionId, ActionState, FixedInputSnapshot, InputDeviceId, InputSnapshot, PhysicalKey,
    PointerButton, PointerId, RawInputEvent,
};
use resonate_platform::{PlatformEvent, PlatformEventKind};

/// Device identifier used for keyboard events produced by the platform adapter.
pub const KEYBOARD_DEVICE: InputDeviceId = InputDeviceId(1);

/// Translate platform scan codes into stable engine physical key codes.
///
/// Known keyboard positions use the built-in [`PhysicalKey`] constants. Other
/// scan codes map into a reserved range that preserves the native scan code and
/// the extended-key flag so the mapping stays deterministic on all platforms.
pub fn map_scan_code(scan_code: u16, extended: bool) -> PhysicalKey {
    if extended {
        return match scan_code {
            0x48 => PhysicalKey::UP,
            0x50 => PhysicalKey::DOWN,
            0x4B => PhysicalKey::LEFT,
            0x4D => PhysicalKey::RIGHT,
            _ => PhysicalKey(0x1_1000 + u32::from(scan_code)),
        };
    }
    match scan_code {
        0x01 => PhysicalKey::ESCAPE,
        0x1C => PhysicalKey::ENTER,
        0x1D => PhysicalKey::LEFT_CTRL,
        0x2A => PhysicalKey::LEFT_SHIFT,
        0x39 => PhysicalKey::SPACE,
        0x11 => PhysicalKey::W,
        0x1E => PhysicalKey::A,
        0x1F => PhysicalKey::S,
        0x20 => PhysicalKey::D,
        _ => PhysicalKey(0x1000 + u32::from(scan_code)),
    }
}

/// Stateful translation from platform events into [`RawInputEvent`] values.
///
/// The adapter tracks absolute pointer positions so platform facts become
/// frame-relative deltas and clears them on focus loss and pointer end.
#[derive(Debug, Clone, Default)]
pub struct PlatformInputAdapter {
    last_positions: BTreeMap<u32, [f32; 2]>,
}

impl PlatformInputAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget tracked pointer positions without producing an input event.
    pub fn reset(&mut self) {
        self.last_positions.clear();
    }

    /// Translate one platform event, if it carries input-relevant facts.
    pub fn translate_event(&mut self, event: &PlatformEvent) -> Option<RawInputEvent> {
        match &event.kind {
            PlatformEventKind::Key {
                scan_code,
                extended,
                pressed,
                repeat,
                ..
            } => Some(RawInputEvent::Key {
                device: KEYBOARD_DEVICE,
                key: map_scan_code(*scan_code, *extended),
                pressed: *pressed,
                repeat: *repeat,
            }),
            PlatformEventKind::PointerMoved {
                pointer,
                device,
                x,
                y,
            } => {
                if !x.is_finite() || !y.is_finite() {
                    return None;
                }
                let position = [*x, *y];
                let delta = self
                    .last_positions
                    .insert(*pointer, position)
                    .map(|previous| [position[0] - previous[0], position[1] - previous[1]])
                    .unwrap_or([0.0, 0.0]);
                Some(RawInputEvent::PointerMove {
                    pointer: PointerId(*pointer),
                    device: InputDeviceId(*device),
                    position,
                    delta,
                })
            }
            PlatformEventKind::PointerButton {
                pointer,
                device,
                button,
                pressed,
            } => {
                if *button >= 32 {
                    return None;
                }
                Some(RawInputEvent::PointerButton {
                    pointer: PointerId(*pointer),
                    device: InputDeviceId(*device),
                    button: PointerButton(*button),
                    pressed: *pressed,
                })
            }
            PlatformEventKind::PointerEnded { pointer, cancelled } => {
                self.last_positions.remove(pointer);
                Some(RawInputEvent::PointerEnd {
                    pointer: PointerId(*pointer),
                    cancelled: *cancelled,
                })
            }
            PlatformEventKind::FocusChanged(false) => {
                self.reset();
                Some(RawInputEvent::FocusLost)
            }
            PlatformEventKind::LifecycleChanged(_)
            | PlatformEventKind::FocusChanged(true)
            | PlatformEventKind::VisibilityChanged(_)
            | PlatformEventKind::SurfaceResized { .. }
            | PlatformEventKind::QuitRequested => None,
        }
    }

    /// Translate an ordered batch of platform events.
    pub fn translate_events<'a>(
        &mut self,
        events: impl IntoIterator<Item = &'a PlatformEvent>,
    ) -> Vec<RawInputEvent> {
        events
            .into_iter()
            .filter_map(|event| self.translate_event(event))
            .collect()
    }
}

/// Read-only input snapshot exposed to systems through `SystemContext::extension`.
///
/// Frame-domain phases receive [`PhaseInput::Frame`] and `FixedUpdate` receives
/// [`PhaseInput::Fixed`], keeping the two time domains separate.
#[derive(Debug, Clone)]
pub enum PhaseInput {
    Frame(Arc<InputSnapshot>),
    Fixed(Arc<FixedInputSnapshot>),
}

impl PhaseInput {
    pub fn frame(&self) -> Option<&InputSnapshot> {
        match self {
            Self::Frame(snapshot) => Some(snapshot),
            Self::Fixed(_) => None,
        }
    }

    pub fn fixed(&self) -> Option<&FixedInputSnapshot> {
        match self {
            Self::Fixed(snapshot) => Some(snapshot),
            Self::Frame(_) => None,
        }
    }

    pub fn action(&self, action: ActionId) -> Option<&ActionState> {
        match self {
            Self::Frame(snapshot) => snapshot.action(action),
            Self::Fixed(snapshot) => snapshot.action(action),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resonate_platform::{EventSource, MonoTime};

    fn event(kind: PlatformEventKind) -> PlatformEvent {
        PlatformEvent {
            timestamp: MonoTime::ZERO,
            source: EventSource::Input,
            sequence: 1,
            kind,
        }
    }

    #[test]
    fn key_mapping_and_fallback_are_stable() {
        assert_eq!(map_scan_code(0x11, false), PhysicalKey::W);
        assert_eq!(map_scan_code(0x48, true), PhysicalKey::UP);
        assert_eq!(map_scan_code(0x7F, false), PhysicalKey(0x107F));
        assert_eq!(map_scan_code(0x7F, true), PhysicalKey(0x1_107F));
    }

    #[test]
    fn pointer_delta_accumulates_from_previous_position() {
        let mut adapter = PlatformInputAdapter::new();
        let first = event(PlatformEventKind::PointerMoved {
            pointer: 2,
            device: 9,
            x: 10.0,
            y: 20.0,
        });
        let second = event(PlatformEventKind::PointerMoved {
            pointer: 2,
            device: 9,
            x: 15.5,
            y: 12.0,
        });
        assert_eq!(
            adapter.translate_event(&first),
            Some(RawInputEvent::PointerMove {
                pointer: PointerId(2),
                device: InputDeviceId(9),
                position: [10.0, 20.0],
                delta: [0.0, 0.0],
            })
        );
        assert_eq!(
            adapter.translate_event(&second),
            Some(RawInputEvent::PointerMove {
                pointer: PointerId(2),
                device: InputDeviceId(9),
                position: [15.5, 12.0],
                delta: [5.5, -8.0],
            })
        );
        assert_eq!(
            adapter.translate_event(&event(PlatformEventKind::PointerEnded {
                pointer: 2,
                cancelled: false,
            })),
            Some(RawInputEvent::PointerEnd {
                pointer: PointerId(2),
                cancelled: false,
            })
        );
        assert_eq!(
            adapter.translate_event(&first),
            Some(RawInputEvent::PointerMove {
                pointer: PointerId(2),
                device: InputDeviceId(9),
                position: [10.0, 20.0],
                delta: [0.0, 0.0],
            })
        );
    }

    #[test]
    fn focus_loss_and_invalid_pointer_facts_are_handled() {
        let mut adapter = PlatformInputAdapter::new();
        let moved = event(PlatformEventKind::PointerMoved {
            pointer: 1,
            device: 4,
            x: 1.0,
            y: 2.0,
        });
        adapter.translate_event(&moved);
        assert_eq!(
            adapter.translate_event(&event(PlatformEventKind::PointerButton {
                pointer: 1,
                device: 4,
                button: 32,
                pressed: true,
            })),
            None
        );
        assert_eq!(
            adapter.translate_event(&event(PlatformEventKind::PointerMoved {
                pointer: 1,
                device: 4,
                x: f32::NAN,
                y: 0.0,
            })),
            None
        );
        assert_eq!(
            adapter.translate_event(&event(PlatformEventKind::FocusChanged(false))),
            Some(RawInputEvent::FocusLost)
        );
        assert_eq!(
            adapter.translate_event(&moved),
            Some(RawInputEvent::PointerMove {
                pointer: PointerId(1),
                device: InputDeviceId(4),
                position: [1.0, 2.0],
                delta: [0.0, 0.0],
            })
        );
        assert_eq!(
            adapter.translate_event(&event(PlatformEventKind::FocusChanged(true))),
            None
        );
    }
}
