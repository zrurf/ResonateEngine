//! Shared schema value types with frozen layouts
//!
//! Handles use two `u32` fields (index/slot plus generation), 8 bytes and
//! align 4, with all-zero meaning invalid. `Optional<T>` matches the schema
//! optional-field layout: a one-byte presence flag followed by the aligned
//! value.

use core::mem::{align_of, size_of};

macro_rules! define_handle {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $name {
            pub index: u32,
            pub generation: u32,
        }

        impl $name {
            /// All-zero invalid handle.
            pub const INVALID: Self = Self {
                index: 0,
                generation: 0,
            };

            #[inline]
            pub const fn new(index: u32, generation: u32) -> Self {
                Self { index, generation }
            }

            #[inline]
            pub const fn is_valid(self) -> bool {
                self.index != 0 || self.generation != 0
            }
        }
    };
}

define_handle!(
    /// Runtime entity handle, matching the ECS 64-bit handle layout.
    EntityHandle
);
define_handle!(
    /// Non-owning runtime asset handle.
    AssetHandle
);
define_handle!(
    /// String table handle.
    StringHandle
);
define_handle!(
    /// Blob table handle.
    BlobHandle
);

/// Optional field wrapper with an explicit presence byte.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Optional<T> {
    pub present: u8,
    pub value: T,
}

impl<T> Optional<T> {
    #[inline]
    pub const fn absent(value: T) -> Self {
        Self { present: 0, value }
    }

    #[inline]
    pub const fn present(value: T) -> Self {
        Self { present: 1, value }
    }

    #[inline]
    pub const fn is_present(&self) -> bool {
        self.present != 0
    }
}

impl<T: Default> Default for Optional<T> {
    fn default() -> Self {
        Self::absent(T::default())
    }
}

const _: () = {
    assert!(size_of::<EntityHandle>() == 8 && align_of::<EntityHandle>() == 4);
    assert!(size_of::<AssetHandle>() == 8 && align_of::<AssetHandle>() == 4);
    assert!(size_of::<StringHandle>() == 8 && align_of::<StringHandle>() == 4);
    assert!(size_of::<BlobHandle>() == 8 && align_of::<BlobHandle>() == 4);
    assert!(size_of::<Optional<u8>>() == 2 && align_of::<Optional<u8>>() == 1);
    assert!(size_of::<Optional<i32>>() == 8 && align_of::<Optional<i32>>() == 4);
};
