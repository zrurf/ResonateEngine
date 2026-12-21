//! Runtime storage for planned frame-shared data slots.

use std::mem::{align_of, size_of};

use crate::graph::{FrameDataId, FrameDataKey, FrameDataPlan, FrameDataValue, PassId};
use thiserror::Error;

/// Errors returned by frame-shared data storage preparation and access.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FrameDataError {
    #[error("unknown frame data key {0:?}")]
    UnknownKey(FrameDataId),
    #[error("frame data key {key:?} expects {expected} bytes, got {actual}")]
    SizeMismatch {
        key: FrameDataId,
        expected: usize,
        actual: usize,
    },
    #[error(
        "frame data key {key:?} value layout (size {value_size}, align {value_align}) does not match storage slot (size {slot_size}, align {slot_align})"
    )]
    TypeLayoutMismatch {
        key: FrameDataId,
        slot_size: usize,
        slot_align: usize,
        value_size: usize,
        value_align: usize,
    },
    #[error("frame data storage is frozen for command recording")]
    Frozen,
    #[error("no prepare pass is active")]
    NoActivePass,
    #[error("prepare pass {0:?} is already active")]
    ActivePass(PassId),
    #[error("unexpected prepare pass {actual:?}; expected {expected:?}")]
    UnexpectedPass {
        expected: Option<PassId>,
        actual: PassId,
    },
    #[error("pass {pass:?} is not the declared producer of frame data key {key:?}")]
    NotProducer { pass: PassId, key: FrameDataId },
    #[error("cannot freeze frame data while prepare pass {0:?} is still active")]
    ActivePassOnFreeze(PassId),
    #[error("cannot freeze frame data before prepare pass {0:?} has run")]
    PendingPreparePass(PassId),
    #[error("frame data storage layout is invalid: {0}")]
    InvalidLayout(String),
}

struct StorageSlot {
    key: FrameDataId,
    offset: usize,
    size: usize,
    align: usize,
    producer: Option<PassId>,
    default_value: Option<Vec<u8>>,
}

/// Per-plan aligned frame-shared data storage.
///
/// Preparation passes run in [`FrameDataPlan::prepare_passes`] order and may
/// only write keys they declare as producers. Reads are always available so
/// preparation can consume dependency keys. [`Self::freeze`] closes the write
/// window before command recording; writes after freeze fail with
/// [`FrameDataError::Frozen`]. [`Self::reset`] prepares the same allocation for
/// the next frame and restores declared defaults without reallocating.
pub struct FrameDataStorage {
    allocation: Vec<u8>,
    base_offset: usize,
    layout_bytes: u64,
    slots: Vec<StorageSlot>,
    prepare_order: Vec<PassId>,
    prepared_passes: usize,
    active_pass: Option<PassId>,
    frozen: bool,
}

impl std::fmt::Debug for FrameDataStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameDataStorage")
            .field("slots", &self.slots.len())
            .field("prepared_passes", &self.prepared_passes)
            .field("active_pass", &self.active_pass)
            .field("frozen", &self.frozen)
            .field("backing_bytes", &self.allocation.len())
            .finish()
    }
}

impl FrameDataStorage {
    pub fn new(plan: &FrameDataPlan) -> Result<Self, FrameDataError> {
        let mut max_align = 1usize;
        let mut slots = Vec::with_capacity(plan.slots().len());
        for slot in plan.slots() {
            let align = usize::try_from(slot.align).map_err(|_| {
                FrameDataError::InvalidLayout(format!("alignment {} exceeds usize", slot.align))
            })?;
            if align == 0 || !align.is_power_of_two() {
                return Err(FrameDataError::InvalidLayout(format!(
                    "slot '{}' alignment {align} is not a non-zero power of two",
                    slot.name
                )));
            }
            let offset = usize::try_from(slot.offset).map_err(|_| {
                FrameDataError::InvalidLayout(format!("slot '{}' offset overflows", slot.name))
            })?;
            let size = slot.size as usize;
            if offset % align != 0 {
                return Err(FrameDataError::InvalidLayout(format!(
                    "slot '{}' offset {offset} is not aligned to {align}",
                    slot.name
                )));
            }
            slots.push(StorageSlot {
                key: slot.key,
                offset,
                size,
                align,
                producer: slot.producer,
                default_value: slot.default_value.clone(),
            });
            max_align = max_align.max(align);
        }
        let buffer_size = usize::try_from(plan.buffer_size()).map_err(|_| {
            FrameDataError::InvalidLayout("frame data buffer size exceeds usize".to_string())
        })?;
        let allocation_size = buffer_size.checked_add(max_align - 1).ok_or_else(|| {
            FrameDataError::InvalidLayout("allocation size overflows".to_string())
        })?;
        for slot in &slots {
            let end = slot
                .offset
                .checked_add(slot.size)
                .ok_or_else(|| FrameDataError::InvalidLayout("slot range overflows".to_string()))?;
            if end > buffer_size {
                return Err(FrameDataError::InvalidLayout(format!(
                    "slot {:?} range [{}, {end}) exceeds buffer size {buffer_size}",
                    slot.key, slot.offset
                )));
            }
            if let Some(default) = &slot.default_value
                && default.len() != slot.size
            {
                return Err(FrameDataError::InvalidLayout(format!(
                    "slot {:?} default length {} does not match size {}",
                    slot.key,
                    default.len(),
                    slot.size
                )));
            }
        }
        let allocation = vec![0u8; allocation_size];
        let base = allocation.as_ptr() as usize;
        let base_offset = (max_align - (base % max_align)) % max_align;
        let mut storage = Self {
            allocation,
            base_offset,
            layout_bytes: plan.buffer_size(),
            slots,
            prepare_order: plan.prepare_passes().to_vec(),
            prepared_passes: 0,
            active_pass: None,
            frozen: false,
        };
        apply_defaults(&mut storage.allocation, storage.base_offset, &storage.slots);
        Ok(storage)
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn buffer_size(&self) -> u64 {
        self.layout_bytes
    }

    pub fn backing_bytes(&self) -> usize {
        self.allocation.len()
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn active_pass(&self) -> Option<PassId> {
        self.active_pass
    }

    pub fn prepared_passes(&self) -> usize {
        self.prepared_passes
    }

    pub fn remaining_prepare_passes(&self) -> usize {
        self.prepare_order
            .len()
            .saturating_sub(self.prepared_passes)
    }

    /// Begin the next preparation pass; passes must run in plan order.
    pub fn begin_pass(&mut self, pass: PassId) -> Result<(), FrameDataError> {
        if self.frozen {
            return Err(FrameDataError::Frozen);
        }
        if let Some(active) = self.active_pass {
            return Err(FrameDataError::ActivePass(active));
        }
        match self.prepare_order.get(self.prepared_passes) {
            Some(&expected) if expected == pass => {
                self.active_pass = Some(pass);
                Ok(())
            }
            expected => Err(FrameDataError::UnexpectedPass {
                expected: expected.copied(),
                actual: pass,
            }),
        }
    }

    /// Finish the currently active preparation pass.
    pub fn end_pass(&mut self) -> Result<(), FrameDataError> {
        if self.active_pass.take().is_none() {
            return Err(FrameDataError::NoActivePass);
        }
        self.prepared_passes += 1;
        Ok(())
    }

    /// Write a key produced by the active preparation pass.
    pub fn write(&mut self, key: FrameDataId, bytes: &[u8]) -> Result<(), FrameDataError> {
        if self.frozen {
            return Err(FrameDataError::Frozen);
        }
        let pass = self.active_pass.ok_or(FrameDataError::NoActivePass)?;
        let slot_index = self
            .slots
            .iter()
            .position(|slot| slot.key == key)
            .ok_or(FrameDataError::UnknownKey(key))?;
        let slot = &self.slots[slot_index];
        if slot.producer != Some(pass) {
            return Err(FrameDataError::NotProducer { pass, key });
        }
        if bytes.len() != slot.size {
            return Err(FrameDataError::SizeMismatch {
                key,
                expected: slot.size,
                actual: bytes.len(),
            });
        }
        let start = self.base_offset + slot.offset;
        self.allocation[start..start + slot.size].copy_from_slice(bytes);
        Ok(())
    }

    /// Write a typed value produced by the active preparation pass.
    pub fn write_value<T: FrameDataValue>(
        &mut self,
        key: FrameDataKey<T>,
        value: &T,
    ) -> Result<(), FrameDataError> {
        let _ = self.slot_for_typed(key)?;
        self.write(key.id(), value.to_bytes())
    }

    /// Read the current bytes for a prepared, defaulted, or zero-initialized key.
    pub fn read(&self, key: FrameDataId) -> Result<&[u8], FrameDataError> {
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.key == key)
            .ok_or(FrameDataError::UnknownKey(key))?;
        let start = self.base_offset + slot.offset;
        Ok(&self.allocation[start..start + slot.size])
    }

    /// Read a typed value using the current bytes for a key.
    pub fn read_value<T: FrameDataValue>(&self, key: FrameDataKey<T>) -> Result<T, FrameDataError> {
        let _ = self.slot_for_typed(key)?;
        let bytes = self.read(key.id())?;
        T::from_bytes(bytes).ok_or(FrameDataError::SizeMismatch {
            key: key.id(),
            expected: size_of::<T>(),
            actual: bytes.len(),
        })
    }

    fn slot_for_typed<T: FrameDataValue>(
        &self,
        key: FrameDataKey<T>,
    ) -> Result<&StorageSlot, FrameDataError> {
        let id = key.id();
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.key == id)
            .ok_or(FrameDataError::UnknownKey(id))?;
        let value_size = size_of::<T>();
        let value_align = align_of::<T>();
        if slot.size != value_size || slot.align != value_align {
            return Err(FrameDataError::TypeLayoutMismatch {
                key: id,
                slot_size: slot.size,
                slot_align: slot.align,
                value_size,
                value_align,
            });
        }
        Ok(slot)
    }

    /// Freeze the storage for command recording after all prepare passes ran.
    pub fn freeze(&mut self) -> Result<(), FrameDataError> {
        if self.frozen {
            return Ok(());
        }
        if let Some(pass) = self.active_pass {
            return Err(FrameDataError::ActivePassOnFreeze(pass));
        }
        if let Some(&pending) = self.prepare_order.get(self.prepared_passes) {
            return Err(FrameDataError::PendingPreparePass(pending));
        }
        self.frozen = true;
        Ok(())
    }

    /// Clear the frame, restore defaults, and reopen the prepare phase.
    pub fn reset(&mut self) {
        self.allocation.fill(0);
        apply_defaults(&mut self.allocation, self.base_offset, &self.slots);
        self.prepared_passes = 0;
        self.active_pass = None;
        self.frozen = false;
    }
}

fn apply_defaults(allocation: &mut [u8], base_offset: usize, slots: &[StorageSlot]) {
    for slot in slots {
        if let Some(default) = &slot.default_value {
            let start = base_offset + slot.offset;
            allocation[start..start + slot.size].copy_from_slice(default);
        }
    }
}
