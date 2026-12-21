//! mimalloc backend using the official Rust bindings
//!
//! Each backend instance owns an independent `mimalloc::Heap`, so allocator
//! instances map to separate heaps with cross-thread free support.

use core::alloc::Layout;
use core::fmt;
use core::ptr::NonNull;

use crate::backend::{AllocatorBackend, BackendCapabilities, normalize_layout};
use crate::error::AllocError;

/// Allocator backend backed by a dedicated mimalloc heap.
pub struct MimallocBackend {
    heap: mimalloc::Heap,
}

impl fmt::Debug for MimallocBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MimallocBackend").finish_non_exhaustive()
    }
}

impl MimallocBackend {
    /// Create a new independent mimalloc heap.
    pub fn new() -> Result<Self, AllocError> {
        mimalloc::Heap::try_new()
            .map(|heap| Self { heap })
            .ok_or(AllocError::OutOfMemory)
    }
}

impl AllocatorBackend for MimallocBackend {
    fn name(&self) -> &'static str {
        "mimalloc"
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            cross_thread_free: true,
            collect: true,
            stats: false,
        }
    }

    fn alloc(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        let layout = normalize_layout(layout);
        NonNull::new(self.heap.alloc(layout)).ok_or(AllocError::OutOfMemory)
    }

    fn alloc_zeroed(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        let layout = normalize_layout(layout);
        NonNull::new(self.heap.alloc_zeroed(layout)).ok_or(AllocError::OutOfMemory)
    }

    unsafe fn realloc(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_size: usize,
    ) -> Result<NonNull<u8>, AllocError> {
        let old_layout = normalize_layout(old_layout);
        let new_size = new_size.max(1);
        // SAFETY: caller guarantees `ptr` came from this backend with `old_layout`.
        let raw = unsafe { self.heap.realloc(ptr.as_ptr(), old_layout, new_size) };
        NonNull::new(raw).ok_or(AllocError::OutOfMemory)
    }

    unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        let layout = normalize_layout(layout);
        // SAFETY: caller guarantees `ptr` came from this backend with `layout`.
        unsafe {
            self.heap.dealloc(ptr.as_ptr(), layout);
        }
    }

    fn collect(&self) -> bool {
        self.heap.collect(true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mimalloc_backend_basic() {
        let backend = MimallocBackend::new().unwrap();
        let layout = Layout::from_size_align(128, 64).unwrap();
        let ptr = backend.alloc_zeroed(layout).unwrap();
        assert_eq!(ptr.as_ptr() as usize % 64, 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), 128) };
        assert!(slice.iter().all(|b| *b == 0));
        // SAFETY: pointer and layout match the previous allocation.
        unsafe { backend.dealloc(ptr, layout) };
        assert!(backend.collect());
    }
}
