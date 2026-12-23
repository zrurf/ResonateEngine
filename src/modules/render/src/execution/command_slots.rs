//! Persistent command recording objects for single-queue frame execution.
//!
//! A pool owns one command pool, command list, and fence per frame slot. Slots are
//! reset when acquired and returned when the frame that used them has completed on
//! the GPU, so steady-state frames no longer create or destroy driver objects.

use std::sync::Arc;

use parking_lot::Mutex;
use resonate_rhi::{
    CommandListHandle, CommandPoolDesc, CommandPoolHandle, Device, FenceHandle, QueueKind, RhiError,
};

/// Upper bound on frame slots; exceeding it means frames are retired later than the
/// presenting loop's in-flight budget allows.
const MAX_SLOTS: usize = 8;

/// Reusable command pool/list/fence sets keyed by the submission queue.
#[derive(Debug)]
pub struct CommandSlotPool {
    state: Mutex<PoolState>,
    timeline: bool,
}

#[derive(Debug, Default)]
struct PoolState {
    slots: Vec<Slot>,
}

#[derive(Debug)]
struct Slot {
    queue: QueueKind,
    in_use: bool,
    pool: CommandPoolHandle,
    list: CommandListHandle,
    fence: FenceHandle,
    fence_value: u64,
}

/// One acquired frame slot. Dropping the lease returns the slot to the pool.
///
/// The caller must only drop the lease after the GPU has finished the work submitted
/// from this slot; [`ExecutedCommands`](super::ExecutedCommands) enforces that by
/// destroying frames during completion polling.
#[derive(Debug)]
pub struct CommandSlotLease {
    pool: Arc<CommandSlotPool>,
    index: usize,
    list: CommandListHandle,
    fence: FenceHandle,
    fence_value: u64,
}

impl CommandSlotLease {
    pub fn command_list(&self) -> CommandListHandle {
        self.list
    }

    pub fn fence(&self) -> FenceHandle {
        self.fence
    }

    /// Value to signal on the completion fence for this frame.
    pub fn fence_value(&self) -> u64 {
        self.fence_value
    }

    /// Reset the slot's command pool before the lease is returned.
    ///
    /// A submitted command list keeps the binding sets it recorded alive in the
    /// RHI's usage tracking until its pool is reset. Resetting eagerly on release
    /// (instead of only when the slot is acquired again) lets callers rebind or
    /// rebuild external render targets between frames.
    pub fn recycle(&self, device: &Device) -> Result<(), RhiError> {
        let state = self.pool.state.lock();
        let slot = state
            .slots
            .get(self.index)
            .ok_or(RhiError::InvalidHandle("command slot"))?;
        device.reset_command_pool(slot.pool)
    }

    pub fn release(&mut self) {
        self.pool.release_slot(self.index);
    }
}

impl Drop for CommandSlotLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl CommandSlotPool {
    pub fn new(timeline: bool) -> Self {
        Self {
            state: Mutex::new(PoolState::default()),
            timeline,
        }
    }

    /// Number of slots created so far; stable across steady-state frames.
    pub fn created_slots(&self) -> usize {
        self.state.lock().slots.len()
    }

    /// Slots that are not currently leased.
    pub fn available_slots(&self) -> usize {
        self.state
            .lock()
            .slots
            .iter()
            .filter(|slot| !slot.in_use)
            .count()
    }

    /// Acquire a free slot, creating one on demand up to [`MAX_SLOTS`].
    ///
    /// Returns `Ok(None)` when every slot is still leased. Resetting the slot is only
    /// valid once the GPU finished its previous submission, which the caller guarantees
    /// by leasing slots exclusively.
    pub fn acquire(
        self: &Arc<Self>,
        device: &Device,
        queue: QueueKind,
    ) -> Result<Option<CommandSlotLease>, RhiError> {
        let mut state = self.state.lock();
        let index = match state
            .slots
            .iter()
            .position(|slot| !slot.in_use && slot.queue == queue)
        {
            Some(index) => index,
            None if state.slots.len() < MAX_SLOTS => {
                let index = state.slots.len();
                let slot = self.create_slot(device, index, queue)?;
                state.slots.push(slot);
                index
            }
            None => return Ok(None),
        };
        let slot = &mut state.slots[index];
        device.reset_command_pool(slot.pool)?;
        if self.timeline {
            slot.fence_value = slot.fence_value.saturating_add(1);
        } else {
            slot.fence_value = 1;
            device.reset_fence(slot.fence)?;
        }
        slot.in_use = true;
        Ok(Some(CommandSlotLease {
            pool: Arc::clone(self),
            index,
            list: slot.list,
            fence: slot.fence,
            fence_value: slot.fence_value,
        }))
    }

    fn create_slot(
        &self,
        device: &Device,
        index: usize,
        queue: QueueKind,
    ) -> Result<Slot, RhiError> {
        let pool = device.create_command_pool(CommandPoolDesc {
            queue,
            thread: 0,
            frame_slot: index as u32,
        })?;
        let list = match device.create_command_list(pool) {
            Ok(list) => list,
            Err(error) => {
                let _ = device.destroy_command_pool(pool);
                return Err(error);
            }
        };
        let fence = match if self.timeline {
            device.create_timeline_fence(0)
        } else {
            device.create_fence()
        } {
            Ok(fence) => fence,
            Err(error) => {
                let _ = device.destroy_command_list(list);
                let _ = device.destroy_command_pool(pool);
                return Err(error);
            }
        };
        Ok(Slot {
            queue,
            in_use: false,
            pool,
            list,
            fence,
            fence_value: 0,
        })
    }

    fn release_slot(&self, index: usize) {
        let mut state = self.state.lock();
        if let Some(slot) = state.slots.get_mut(index) {
            slot.in_use = false;
        }
    }

    /// Destroy every slot's driver objects. The pool must not be used afterwards.
    pub fn destroy(&self, device: &Device) -> Result<(), RhiError> {
        let slots = std::mem::take(&mut self.state.lock().slots);
        let mut first_error = None;
        for slot in slots.into_iter().rev() {
            if let Err(error) = device.destroy_command_list(slot.list)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
            if let Err(error) = device.destroy_command_pool(slot.pool)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
            if let Err(error) = device.destroy_fence(slot.fence)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }
}
