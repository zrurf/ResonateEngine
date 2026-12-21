//! Scoped bump arena
//!
//! Allocations bump a pointer inside chunked buffers obtained from a memory
//! domain. Individual allocations cannot be freed; use checkpoints/rollback or
//! reset to reclaim ranges. Only POD/byte data belongs in an arena; values with
//! destructors must be handled by the caller before reset.

use core::alloc::Layout;
use core::ptr::NonNull;

use crate::domain::MemoryDomain;
use crate::error::AllocError;

const DEFAULT_CHUNK_ALIGN: usize = 16;

/// Default arena chunk size in bytes.
pub const DEFAULT_ARENA_CHUNK_SIZE: usize = 64 * 1024;

/// Position in an arena's allocation history returned by [`Arena::checkpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArenaCheckpoint {
    chunks_len: usize,
    offset: usize,
}

struct Chunk {
    ptr: NonNull<u8>,
    layout: Layout,
}

/// Chunked bump allocator backed by a [`MemoryDomain`].
pub struct Arena {
    domain: MemoryDomain,
    chunk_size: usize,
    chunks: Vec<Chunk>,
    current_offset: usize,
}

// SAFETY: chunks are owned by the arena and the domain backend supports
// cross-thread deallocation, so moving the arena between threads is sound.
unsafe impl Send for Arena {}

impl Arena {
    /// Create an empty arena with the given chunk size; zero is rejected.
    pub fn new(domain: MemoryDomain, chunk_size: usize) -> Result<Self, AllocError> {
        if chunk_size == 0 {
            return Err(AllocError::InvalidLayout);
        }
        Ok(Self {
            domain,
            chunk_size,
            chunks: Vec::new(),
            current_offset: 0,
        })
    }

    /// Create an empty arena with [`DEFAULT_ARENA_CHUNK_SIZE`].
    pub fn with_default_chunk_size(domain: MemoryDomain) -> Self {
        Self {
            domain,
            chunk_size: DEFAULT_ARENA_CHUNK_SIZE,
            chunks: Vec::new(),
            current_offset: 0,
        }
    }

    /// Borrow the backing domain.
    pub fn domain(&self) -> &MemoryDomain {
        &self.domain
    }

    /// Allocate raw bytes for `layout`; the pointer stays valid until rollback
    /// before it, reset, or arena drop.
    pub fn alloc_raw(&mut self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        if layout.size() == 0 {
            // SAFETY: `layout.align()` is non-zero, so the resulting pointer is non-null and aligned.
            return Ok(unsafe {
                NonNull::new_unchecked(std::ptr::without_provenance_mut::<u8>(layout.align()))
            });
        }
        if let Some(chunk) = self.chunks.last() {
            let base = chunk.ptr.as_ptr() as usize;
            let align = layout.align();
            let aligned_addr = (base + self.current_offset + (align - 1)) & !(align - 1);
            let offset = aligned_addr - base;
            if let Some(end) = offset.checked_add(layout.size())
                && end <= chunk.layout.size()
            {
                self.current_offset = end;
                // SAFETY: `offset + size <= chunk capacity` and aligned to `layout.align()`.
                let ptr = unsafe { chunk.ptr.as_ptr().add(offset) };
                // SAFETY: pointer is non-null and properly aligned.
                return Ok(unsafe { NonNull::new_unchecked(ptr) });
            }
        }
        let chunk_align = layout.align().max(DEFAULT_CHUNK_ALIGN);
        let chunk_size = self.chunk_size.max(layout.size());
        let chunk_layout = Layout::from_size_align(chunk_size, chunk_align)
            .map_err(|_| AllocError::InvalidLayout)?;
        let ptr = self
            .domain
            .alloc(chunk_layout, Some("memory.arena.chunk"))?;
        self.chunks.push(Chunk {
            ptr,
            layout: chunk_layout,
        });
        self.current_offset = layout.size();
        Ok(ptr)
    }

    /// Allocate a mutable byte slice of `len` bytes aligned to `align`.
    pub fn alloc_bytes(&mut self, len: usize, align: usize) -> Result<&mut [u8], AllocError> {
        let layout = Layout::from_size_align(len, align).map_err(|_| AllocError::InvalidLayout)?;
        let ptr = self.alloc_raw(layout)?;
        // SAFETY: `ptr` is valid and aligned for `len` bytes until the borrow of
        // the arena ends; the returned slice is tied to that borrow.
        Ok(unsafe { std::slice::from_raw_parts_mut(ptr.as_ptr(), len) })
    }

    /// Copy `value` into the arena and return a reference tied to the arena borrow.
    pub fn alloc_copy<T: Copy>(&mut self, value: T) -> Result<&mut T, AllocError> {
        let layout = Layout::new::<T>();
        let ptr = self.alloc_raw(layout)?;
        // SAFETY: `ptr` is aligned for `T` and large enough for one value.
        let typed = ptr.cast::<T>();
        // SAFETY: the allocation is uninitialized and valid for writes of `T`.
        unsafe {
            typed.as_ptr().write(value);
        }
        // SAFETY: the value was just initialized and lives as long as the arena borrow.
        Ok(unsafe { &mut *typed.as_ptr() })
    }

    /// Record the current allocation position.
    pub fn checkpoint(&self) -> ArenaCheckpoint {
        ArenaCheckpoint {
            chunks_len: self.chunks.len(),
            offset: self.current_offset,
        }
    }

    /// Release all allocations made after `checkpoint`.
    ///
    /// # Panics
    ///
    /// Panics if `checkpoint` was taken from an arena with more chunks than the
    /// current one (for example after [`Self::reset`]).
    pub fn rollback(&mut self, checkpoint: ArenaCheckpoint) {
        assert!(
            checkpoint.chunks_len <= self.chunks.len(),
            "arena checkpoint is no longer valid"
        );
        while self.chunks.len() > checkpoint.chunks_len {
            let chunk = self.chunks.pop().expect("chunk count checked above");
            // SAFETY: the chunk was allocated from this domain with `chunk.layout`.
            unsafe {
                self.domain.dealloc(chunk.ptr, chunk.layout);
            }
        }
        self.current_offset = if self.chunks.is_empty() {
            0
        } else {
            checkpoint.offset
        };
    }

    /// Release all allocations and keep at most the first chunk for reuse.
    pub fn reset(&mut self) {
        while self.chunks.len() > 1 {
            let chunk = self.chunks.pop().expect("length checked above");
            // SAFETY: the chunk was allocated from this domain with `chunk.layout`.
            unsafe {
                self.domain.dealloc(chunk.ptr, chunk.layout);
            }
        }
        self.current_offset = 0;
    }

    /// Number of currently allocated chunk buffers.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Total capacity of all chunk buffers in bytes.
    pub fn capacity_bytes(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.layout.size()).sum()
    }
}

impl core::fmt::Debug for Arena {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Arena")
            .field("domain", &self.domain.name())
            .field("chunk_size", &self.chunk_size)
            .field("chunk_count", &self.chunks.len())
            .field("current_offset", &self.current_offset)
            .finish()
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        for chunk in self.chunks.drain(..) {
            // SAFETY: each chunk was allocated from the domain with `chunk.layout`.
            unsafe {
                self.domain.dealloc(chunk.ptr, chunk.layout);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::DomainConfig;

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn allocates_aligned_blocks_and_reclaims_on_drop() {
        let domain = MemoryDomain::new_default(DomainConfig::new("arena")).unwrap();
        let mut arena = Arena::new(domain.clone(), 128).unwrap();
        let a = arena.alloc_raw(layout(8, 64)).unwrap();
        let b = arena.alloc_raw(layout(16, 16)).unwrap();
        assert_eq!(a.as_ptr() as usize % 64, 0);
        assert_eq!(b.as_ptr() as usize % 16, 0);
        assert_eq!(arena.chunk_count(), 1);
        assert!(domain.counters().current_bytes >= 128);

        let slice = arena.alloc_bytes(32, 8).unwrap();
        slice.fill(7);
        assert!(slice.iter().all(|b| *b == 7));

        let value = arena.alloc_copy(0x1234_5678u32).unwrap();
        assert_eq!(*value, 0x1234_5678);

        // Large allocation requires its own chunk.
        let large = arena.alloc_raw(layout(1024, 16)).unwrap();
        assert_eq!(large.as_ptr() as usize % 16, 0);
        assert_eq!(arena.chunk_count(), 2);

        drop(arena);
        assert_eq!(domain.counters().current_bytes, 0);
        assert_eq!(domain.counters().dealloc_count, 2);
    }

    #[test]
    fn checkpoint_rollback_and_reset() {
        let domain = MemoryDomain::new_default(DomainConfig::new("arena-cp")).unwrap();
        let mut arena = Arena::new(domain.clone(), 64).unwrap();
        let first = arena.alloc_raw(layout(8, 8)).unwrap();
        let checkpoint = arena.checkpoint();
        let second = arena.alloc_raw(layout(8, 8)).unwrap();
        assert_ne!(first, second);
        let third = arena.alloc_raw(layout(128, 16)).unwrap();
        assert_eq!(arena.chunk_count(), 2);
        assert_ne!(third, second);

        arena.rollback(checkpoint);
        assert_eq!(arena.chunk_count(), 1);
        assert!(domain.counters().current_bytes >= 64);

        let reused = arena.alloc_raw(layout(8, 8)).unwrap();
        assert_eq!(reused, second);

        let checkpoint = arena.checkpoint();
        let _ = arena.alloc_raw(layout(256, 16)).unwrap();
        assert_eq!(arena.chunk_count(), 2);
        arena.reset();
        assert_eq!(arena.chunk_count(), 1);
        arena.rollback(checkpoint);
    }

    #[test]
    fn zero_size_allocation_is_aligned_and_does_not_allocate_chunks() {
        let domain = MemoryDomain::new_default(DomainConfig::new("arena-zero")).unwrap();
        let mut arena = Arena::with_default_chunk_size(domain.clone());
        let ptr = arena.alloc_raw(layout(0, 32)).unwrap();
        assert_eq!(ptr.as_ptr() as usize % 32, 0);
        assert_eq!(arena.chunk_count(), 0);
        assert_eq!(domain.counters().current_bytes, 0);
    }

    #[test]
    fn invalid_chunk_size_rejected() {
        let domain = MemoryDomain::new_default(DomainConfig::new("arena-bad")).unwrap();
        assert_eq!(
            Arena::new(domain, 0).map(|_| ()),
            Err(AllocError::InvalidLayout)
        );
    }
}
