//! Typed frame-shared data keys and POD payload contract.

use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::mem::size_of;
use std::ptr;

use crate::graph::FrameDataId;

/// Trait marker for fixed-size plain-old-data values stored in frame data slots.
///
/// # Safety
///
/// Implementors must satisfy all of the following:
/// - every bit pattern of `size_of::<Self>()` bytes is a valid value;
/// - the type contains no padding bytes, pointers, references, or interior mutability;
/// - the type is `Copy` and has no drop glue.
///
/// Primitive integers, floats, and arrays of [`FrameDataValue`] satisfy these
/// rules. Types with invalid bit patterns (for example `bool`, `char`, or
/// nonzero integer wrappers) must not implement this trait.
pub unsafe trait FrameDataValue: Copy + 'static {
    /// View this value as raw native-endian bytes.
    fn to_bytes(&self) -> &[u8] {
        // SAFETY: the trait contract guarantees the value has no padding and is
        // initialized for its full size, and `self` is valid for reads.
        unsafe { std::slice::from_raw_parts(ptr::from_ref(self).cast::<u8>(), size_of::<Self>()) }
    }

    /// Decode a value from exactly `size_of::<Self>()` bytes.
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != size_of::<Self>() {
            return None;
        }
        // SAFETY: length was checked and the trait contract guarantees all bit
        // patterns are valid; unaligned reads are permitted for any source slice.
        Some(unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<Self>()) })
    }
}

unsafe impl FrameDataValue for u8 {}
unsafe impl FrameDataValue for u16 {}
unsafe impl FrameDataValue for u32 {}
unsafe impl FrameDataValue for u64 {}
unsafe impl FrameDataValue for u128 {}
unsafe impl FrameDataValue for usize {}
unsafe impl FrameDataValue for i8 {}
unsafe impl FrameDataValue for i16 {}
unsafe impl FrameDataValue for i32 {}
unsafe impl FrameDataValue for i64 {}
unsafe impl FrameDataValue for i128 {}
unsafe impl FrameDataValue for isize {}
unsafe impl FrameDataValue for f32 {}
unsafe impl FrameDataValue for f64 {}

// SAFETY: arrays of valid POD values have the same alignment and no padding.
unsafe impl<T: FrameDataValue, const N: usize> FrameDataValue for [T; N] {}

/// Type-checked handle to a frame-shared data key.
///
/// Convert it into a [`FrameDataId`] for pass declarations or use the typed
/// accessors on [`crate::graph::FrameDataStorage`]. The handle is a lightweight ID
/// wrapper and does not own the graph or its storage.
pub struct FrameDataKey<T: FrameDataValue> {
    id: FrameDataId,
    _marker: PhantomData<fn() -> T>,
}

impl<T: FrameDataValue> FrameDataKey<T> {
    /// Wrap an existing key id; storage access still validates the value layout.
    pub const fn from_id(id: FrameDataId) -> Self {
        Self {
            id,
            _marker: PhantomData,
        }
    }

    /// Return the underlying untyped key id.
    pub const fn id(self) -> FrameDataId {
        self.id
    }
}

impl<T: FrameDataValue> Clone for FrameDataKey<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: FrameDataValue> Copy for FrameDataKey<T> {}

impl<T: FrameDataValue> PartialEq for FrameDataKey<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<T: FrameDataValue> Eq for FrameDataKey<T> {}

impl<T: FrameDataValue> Hash for FrameDataKey<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl<T: FrameDataValue> std::fmt::Debug for FrameDataKey<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FrameDataKey").field(&self.id).finish()
    }
}

impl<T: FrameDataValue> From<FrameDataKey<T>> for FrameDataId {
    fn from(key: FrameDataKey<T>) -> Self {
        key.id()
    }
}
