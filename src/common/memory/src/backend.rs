//! Allocator backend contract and system backend
//!
//! Backends only implement raw allocation and capabilities; domains, budgets,
//! tags, and diagnostics live in the engine memory system above them.

use core::alloc::Layout;
use core::fmt;
use core::ptr::{self, NonNull};

use crate::error::AllocError;

/// Normalize a zero-sized layout to a one-byte allocation so backends never see
/// a zero-size request.
#[inline]
pub fn normalize_layout(layout: Layout) -> Layout {
    if layout.size() == 0 {
        Layout::from_size_align(1, layout.align()).unwrap_or(layout)
    } else {
        layout
    }
}

/// Optional backend capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendCapabilities {
    /// Allocations and frees may happen on different threads.
    pub cross_thread_free: bool,
    /// Backend can return unused pages to the OS.
    pub collect: bool,
    /// Backend reports statistics.
    pub stats: bool,
}

/// Backend-level allocation statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackendStats {
    pub allocated_bytes: u64,
    pub peak_bytes: u64,
}

/// Raw allocator backend contract.
///
/// Backends must accept any valid `Layout` (including zero size), must be safe
/// to call from any thread, and must not block on game or managed callbacks.
pub trait AllocatorBackend: Send + Sync + fmt::Debug {
    /// Short backend name for diagnostics.
    fn name(&self) -> &'static str;

    /// Backend capabilities.
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            cross_thread_free: true,
            collect: false,
            stats: false,
        }
    }

    /// Allocate a block for `layout`.
    fn alloc(&self, layout: Layout) -> Result<NonNull<u8>, AllocError>;

    /// Allocate a zero-initialized block for `layout`.
    fn alloc_zeroed(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        let ptr = self.alloc(layout)?;
        // SAFETY: the freshly allocated block is valid for `layout.size()` bytes.
        unsafe {
            ptr::write_bytes(ptr.as_ptr(), 0, layout.size());
        }
        Ok(ptr)
    }

    /// Reallocate `ptr` to `new_size` with the same alignment as `old_layout`.
    ///
    /// # Safety
    ///
    /// `ptr` must have been allocated by this backend with `old_layout` and not
    /// freed. `new_size` must be non-zero.
    unsafe fn realloc(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_size: usize,
    ) -> Result<NonNull<u8>, AllocError>;

    /// Free `ptr`.
    ///
    /// # Safety
    ///
    /// `ptr` must have been allocated by this backend with `layout` and not
    /// freed.
    unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout);

    /// Optional backend statistics.
    fn stats(&self) -> Option<BackendStats> {
        None
    }

    /// Release unused pages to the OS; returns true when supported.
    fn collect(&self) -> bool {
        false
    }
}

/// Allocator backend backed by the platform C allocator via `std::alloc`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemBackend;

impl AllocatorBackend for SystemBackend {
    fn name(&self) -> &'static str {
        "system"
    }

    fn alloc(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        let layout = normalize_layout(layout);
        // SAFETY: `layout` has non-zero size and valid alignment.
        let raw = unsafe { std::alloc::alloc(layout) };
        NonNull::new(raw).ok_or(AllocError::OutOfMemory)
    }

    fn alloc_zeroed(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        let layout = normalize_layout(layout);
        // SAFETY: `layout` has non-zero size and valid alignment.
        let raw = unsafe { std::alloc::alloc_zeroed(layout) };
        NonNull::new(raw).ok_or(AllocError::OutOfMemory)
    }

    unsafe fn realloc(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_size: usize,
    ) -> Result<NonNull<u8>, AllocError> {
        let old_layout = normalize_layout(old_layout);
        let new_size = new_size.max(1);
        // SAFETY: caller guarantees `ptr` came from this backend with `old_layout`
        // and `new_size` is non-zero.
        let raw = unsafe { std::alloc::realloc(ptr.as_ptr(), old_layout, new_size) };
        NonNull::new(raw).ok_or(AllocError::OutOfMemory)
    }

    unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        let layout = normalize_layout(layout);
        // SAFETY: caller guarantees `ptr` came from this backend with `layout`.
        unsafe {
            std::alloc::dealloc(ptr.as_ptr(), layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_backend_supports_zero_size_and_alignment() {
        let zero = Layout::from_size_align(0, 8).unwrap();
        let ptr = SystemBackend.alloc(zero).unwrap();
        assert_eq!(ptr.as_ptr() as usize % 8, 0);
        // SAFETY: pointer and layout match the previous allocation.
        unsafe { SystemBackend.dealloc(ptr, zero) };

        let aligned = Layout::from_size_align(64, 64).unwrap();
        let ptr = SystemBackend.alloc(aligned).unwrap();
        assert_eq!(ptr.as_ptr() as usize % 64, 0);
        // SAFETY: pointer and layout match the previous allocation.
        unsafe { SystemBackend.dealloc(ptr, aligned) };
    }

    #[test]
    fn system_backend_realloc_preserves_bytes() {
        let old = Layout::from_size_align(16, 8).unwrap();
        let ptr = SystemBackend.alloc(old).unwrap();
        // SAFETY: `ptr` is valid for 16 bytes.
        unsafe {
            ptr::write_bytes(ptr.as_ptr(), 0xAB, 16);
        }
        // SAFETY: pointer and layout match the previous allocation, new size is non-zero.
        let grown = unsafe { SystemBackend.realloc(ptr, old, 64).unwrap() };
        let slice = unsafe { std::slice::from_raw_parts(grown.as_ptr(), 16) };
        assert!(slice.iter().all(|b| *b == 0xAB));
        let grown_layout = Layout::from_size_align(64, 8).unwrap();
        // SAFETY: pointer and layout match the previous reallocation.
        unsafe { SystemBackend.dealloc(grown, grown_layout) };
    }
}
