//! Generational lightweight handles and internal handle table.

macro_rules! define_handle {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name {
            index: u32,
            generation: u32,
        }

        impl $name {
            pub const INVALID: Self = Self {
                index: u32::MAX,
                generation: 0,
            };

            pub const fn from_parts(index: u32, generation: u32) -> Self {
                Self { index, generation }
            }

            pub const fn index(self) -> u32 {
                self.index
            }

            pub const fn generation(self) -> u32 {
                self.generation
            }

            pub const fn is_valid(self) -> bool {
                self.index != u32::MAX && self.generation != 0
            }
        }
    };
}

define_handle!(
    /// Generational handle to a device buffer.
    BufferHandle
);
define_handle!(
    /// Generational handle to a device texture.
    TextureHandle
);
define_handle!(
    /// Generational handle to a device texture view.
    TextureViewHandle
);
define_handle!(
    /// Generational handle to a sampler object.
    SamplerHandle
);
define_handle!(
    /// Generational handle to a compiled shader module.
    ShaderModuleHandle
);
define_handle!(
    /// Generational handle to a binding layout.
    BindingLayoutHandle
);
define_handle!(
    /// Generational handle to a pipeline layout.
    PipelineLayoutHandle
);
define_handle!(
    /// Generational handle to a binding set.
    BindingSetHandle
);
define_handle!(
    /// Generational handle to a graphics pipeline.
    GraphicsPipelineHandle
);
define_handle!(
    /// Generational handle to a GPU query pool.
    QueryPoolHandle
);
define_handle!(
    /// Generational handle to a native pipeline cache.
    PipelineCacheHandle
);
define_handle!(
    /// Generational handle to a compute pipeline.
    ComputePipelineHandle
);
define_handle!(
    /// Generational handle to an immutable render pass object.
    RenderPassHandle
);
define_handle!(
    /// Generational handle to a framebuffer binding attachment views.
    FramebufferHandle
);
define_handle!(
    /// Generational handle to a command pool.
    CommandPoolHandle
);
define_handle!(
    /// Generational handle to a command list.
    CommandListHandle
);
define_handle!(
    /// Generational handle to a device queue.
    QueueHandle
);
define_handle!(
    /// Generational handle to a synchronization fence.
    FenceHandle
);
define_handle!(
    /// Generational handle to a presentation surface.
    SurfaceHandle
);
define_handle!(
    /// Generational handle to a swapchain.
    SwapchainHandle
);
define_handle!(
    /// Generational handle to an explicit memory allocation.
    AllocationHandle
);

/// Access to handle parts independent of the concrete handle type.
pub(crate) trait RawHandle: Copy {
    fn parts(self) -> (u32, u32);
    fn from_raw(index: u32, generation: u32) -> Self;
}

macro_rules! impl_raw_handle {
    ($($name:ident),* $(,)?) => {
        $(
            impl RawHandle for $name {
                fn parts(self) -> (u32, u32) {
                    (self.index, self.generation)
                }

                fn from_raw(index: u32, generation: u32) -> Self {
                    Self::from_parts(index, generation)
                }
            }
        )*
    };
}

impl_raw_handle!(
    BufferHandle,
    TextureHandle,
    TextureViewHandle,
    SamplerHandle,
    ShaderModuleHandle,
    BindingLayoutHandle,
    PipelineLayoutHandle,
    BindingSetHandle,
    GraphicsPipelineHandle,
    QueryPoolHandle,
    PipelineCacheHandle,
    ComputePipelineHandle,
    RenderPassHandle,
    FramebufferHandle,
    CommandPoolHandle,
    CommandListHandle,
    QueueHandle,
    FenceHandle,
    SurfaceHandle,
    SwapchainHandle,
    AllocationHandle
);

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// Slot table with monotonically increasing generation per reused slot.
pub(crate) struct HandleTable<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
}

impl<T> Default for HandleTable<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> HandleTable<T> {
    pub(crate) fn insert<H: RawHandle>(&mut self, value: T) -> H {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation = next_generation(slot.generation);
            slot.value = Some(value);
            H::from_raw(index, slot.generation)
        } else {
            let index = u32::try_from(self.slots.len()).expect("handle table slot overflow");
            self.slots.push(Slot {
                generation: 1,
                value: Some(value),
            });
            H::from_raw(index, 1)
        }
    }

    pub(crate) fn get<H: RawHandle>(&self, handle: H) -> Option<&T> {
        let (index, generation) = handle.parts();
        let slot = self.slots.get(index as usize)?;
        if slot.generation == generation {
            slot.value.as_ref()
        } else {
            None
        }
    }

    pub(crate) fn get_mut<H: RawHandle>(&mut self, handle: H) -> Option<&mut T> {
        let (index, generation) = handle.parts();
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation == generation {
            slot.value.as_mut()
        } else {
            None
        }
    }

    pub(crate) fn remove<H: RawHandle>(&mut self, handle: H) -> Option<T> {
        let (index, generation) = handle.parts();
        let slot = self.slots.get_mut(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        let value = slot.value.take()?;
        self.free.push(index);
        Some(value)
    }

    /// Put a previously removed value back into its original slot if the
    /// slot has not been reused. Used to roll back backend destroy failures
    /// without holding the device state lock across the backend call.
    pub(crate) fn restore<H: RawHandle>(&mut self, handle: H, value: T) -> bool {
        let (index, generation) = handle.parts();
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return false;
        };
        if slot.generation != generation || slot.value.is_some() {
            return false;
        }
        slot.value = Some(value);
        if let Some(position) = self.free.iter().position(|&free| free == index) {
            self.free.swap_remove(position);
        }
        true
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.slots.iter().filter_map(|slot| slot.value.as_ref())
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.slots.iter_mut().filter_map(|slot| slot.value.as_mut())
    }
}

fn next_generation(current: u32) -> u32 {
    let next = current.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_reinstates_removed_handle_until_slot_reuse() {
        let mut table: HandleTable<u32> = HandleTable::default();
        let handle: BufferHandle = table.insert(7);
        assert_eq!(table.get(handle), Some(&7));
        let value = table.remove(handle).expect("handle should exist");
        assert!(table.get(handle).is_none());
        assert!(table.restore(handle, value));
        assert_eq!(table.get(handle), Some(&7));

        let value = table.remove(handle).expect("handle should exist");
        assert_eq!(value, 7);
        let reused: BufferHandle = table.insert(9);
        assert_eq!(reused.index(), handle.index());
        assert_ne!(reused.generation(), handle.generation());
        assert!(!table.restore(handle, value));
        assert_eq!(table.get(reused), Some(&9));
    }
}
