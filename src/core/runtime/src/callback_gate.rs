//! Quiescence gate for managed callbacks during hot-update swaps

use parking_lot::{Condvar, Mutex, MutexGuard};
use std::cell::Cell;

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[derive(Debug)]
struct GateState {
    open: bool,
    active: u32,
    total_entries: u64,
}

impl Default for GateState {
    fn default() -> Self {
        Self {
            open: true,
            active: 0,
            total_entries: 0,
        }
    }
}

/// Gate that pauses new managed callbacks and drains in-flight callbacks.
///
/// The engine closes the gate at a safe frame/phase boundary before swapping
/// dispatch slots or unloading a collectible assembly, waits until no callback
/// is active, performs the swap, and reopens the gate.
#[derive(Debug, Default)]
pub struct ManagedCallbackGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

impl ManagedCallbackGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.lock_state().open
    }

    pub fn active_callbacks(&self) -> u32 {
        self.lock_state().active
    }

    pub fn total_entries(&self) -> u64 {
        self.lock_state().total_entries
    }

    /// Enter a managed callback, blocking while the gate is closed.
    pub fn enter(&self) -> ManagedCallbackGuard<'_> {
        let mut state = self.lock_state();
        while !state.open {
            self.changed.wait(&mut state);
        }
        state.active = state.active.saturating_add(1);
        state.total_entries = state.total_entries.saturating_add(1);
        CALLBACK_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        ManagedCallbackGuard { gate: self }
    }

    /// Prevent new managed callbacks from starting.
    pub fn close(&self) {
        self.lock_state().open = false;
    }

    /// Wait until no managed callback is active.
    pub fn wait_idle(&self) {
        let mut state = self.lock_state();
        while state.active > 0 {
            self.changed.wait(&mut state);
        }
    }

    /// Allow blocked and new managed callbacks to proceed.
    pub fn open(&self) {
        self.lock_state().open = true;
        self.changed.notify_all();
    }

    /// Close the gate, wait for all active callbacks, run `action`, then reopen.
    ///
    /// Must not be called from inside a managed callback (same thread), since
    /// that callback is itself counted as active.
    pub fn quiesce<R>(&self, action: impl FnOnce() -> R) -> R {
        let depth = CALLBACK_DEPTH.with(Cell::get);
        assert_eq!(
            depth, 0,
            "ManagedCallbackGate::quiesce must not be called from inside a managed callback"
        );
        self.close();
        self.wait_idle();
        struct Reopen<'a>(&'a ManagedCallbackGate);
        impl Drop for Reopen<'_> {
            fn drop(&mut self) {
                self.0.open();
            }
        }
        let _reopen = Reopen(self);
        action()
    }

    fn lock_state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock()
    }
}

/// Active managed callback registration; releases the gate count on drop.
#[derive(Debug)]
pub struct ManagedCallbackGuard<'a> {
    gate: &'a ManagedCallbackGate,
}

impl Drop for ManagedCallbackGuard<'_> {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
        let mut state = self.gate.lock_state();
        state.active = state.active.saturating_sub(1);
        if state.active == 0 {
            self.gate.changed.notify_all();
        }
    }
}
