//! Host-visible buffer mapping, write flushing, and readback invalidation.

use std::ops::{Deref, DerefMut};

use crate::device::Device;
use crate::error::RhiError;
use crate::handles::BufferHandle;
use crate::types::MemoryKind;

/// A host mapping over a subrange of an upload or readback buffer.
///
/// The mapping is released when the guard is dropped. Buffers cannot be
/// destroyed or mapped a second time while a guard is alive.
pub struct MappedBuffer<'a> {
    device: &'a Device,
    handle: BufferHandle,
    offset: u64,
    len: usize,
    ptr: *mut u8,
}

// The guard intentionally does not implement Send or Sync: the raw pointer is
// tied to the borrowed Device and must stay on the mapping thread.
impl std::fmt::Debug for MappedBuffer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedBuffer")
            .field("handle", &self.handle)
            .field("offset", &self.offset)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl MappedBuffer<'_> {
    pub fn handle(&self) -> BufferHandle {
        self.handle
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Flush `size` bytes at `offset` (relative to the mapped subrange).
    pub fn flush_range(&self, offset: u64, size: u64) -> Result<(), RhiError> {
        let (absolute_offset, size) = self.validate_subrange(offset, size, "flush")?;
        if let Some(backend) = &self.device.backend_device {
            backend.flush_buffer_range(self.handle, absolute_offset, size)?;
        }
        Ok(())
    }

    /// Flush the entire mapped subrange.
    pub fn flush(&self) -> Result<(), RhiError> {
        self.flush_range(0, self.len as u64)
    }

    /// Invalidate `size` bytes at `offset` (relative to the mapped subrange)
    /// so subsequent host reads observe device writes.
    pub fn invalidate_range(&self, offset: u64, size: u64) -> Result<(), RhiError> {
        let (absolute_offset, size) = self.validate_subrange(offset, size, "invalidate")?;
        if let Some(backend) = &self.device.backend_device {
            backend.invalidate_buffer_range(self.handle, absolute_offset, size)?;
        }
        Ok(())
    }

    /// Invalidate the entire mapped subrange.
    pub fn invalidate(&self) -> Result<(), RhiError> {
        self.invalidate_range(0, self.len as u64)
    }

    fn validate_subrange(
        &self,
        offset: u64,
        size: u64,
        operation: &'static str,
    ) -> Result<(u64, u64), RhiError> {
        if size == 0 {
            return Err(RhiError::InvalidArgument(format!(
                "mapped buffer {operation} size must be greater than zero"
            )));
        }
        let end = offset.checked_add(size).ok_or_else(|| {
            RhiError::InvalidArgument(format!("mapped buffer {operation} range overflows"))
        })?;
        if end > self.len as u64 {
            return Err(RhiError::InvalidArgument(format!(
                "mapped buffer {operation} range [{offset}, {end}) exceeds mapped length {}",
                self.len
            )));
        }
        let absolute = self.offset.checked_add(offset).ok_or_else(|| {
            RhiError::InvalidArgument(format!("mapped buffer {operation} offset overflows"))
        })?;
        Ok((absolute, size))
    }
}

impl Deref for MappedBuffer<'_> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        // SAFETY: `ptr` was returned by the backend for the buffer allocation
        // (or points into the null backend's host storage), remains live until
        // `unmap_buffer_inner`, and covers `len` bytes.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl DerefMut for MappedBuffer<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: as in `deref`, with exclusive access guaranteed by `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for MappedBuffer<'_> {
    fn drop(&mut self) {
        let _ = self.device.unmap_buffer_inner(self.handle);
    }
}

impl Device {
    /// Map a host-visible (`Upload` or `Readback`) buffer subrange for CPU
    /// access.
    pub fn map_buffer(
        &self,
        handle: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<MappedBuffer<'_>, RhiError> {
        if size == 0 {
            return Err(RhiError::InvalidArgument(
                "mapped buffer range size must be greater than zero".to_string(),
            ));
        }
        let end = offset.checked_add(size).ok_or_else(|| {
            RhiError::InvalidArgument("mapped buffer range overflows".to_string())
        })?;
        let len = usize::try_from(size).map_err(|_| {
            RhiError::InvalidArgument(format!(
                "mapped buffer range size {size} does not fit host address space"
            ))
        })?;
        let null_mapped_ptr = {
            let mut state = self.lock_state();
            let buffer = state
                .buffers
                .get_mut(handle)
                .ok_or(RhiError::InvalidHandle("buffer"))?;
            if buffer.desc.memory == MemoryKind::DeviceLocal {
                return Err(RhiError::InvalidArgument(
                    "DeviceLocal buffer memory is not host mappable".to_string(),
                ));
            }
            if end > buffer.desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "mapped buffer range [{offset}, {end}) exceeds buffer size {}",
                    buffer.desc.size
                )));
            }
            if buffer.mapped {
                return Err(RhiError::ResourceInUse("buffer is already mapped"));
            }
            buffer.mapped = true;
            if self.backend_device.is_none() {
                if let Some(host_data) = buffer.host_data.as_mut() {
                    // SAFETY: `offset + size <= desc.size`, which matches host_data len
                    // for null-backend host-visible buffers.
                    Some(unsafe { host_data.as_mut_ptr().add(offset as usize) })
                } else if let Some(allocation_handle) = buffer.allocation {
                    let allocation = state
                        .allocations
                        .get_mut(allocation_handle)
                        .ok_or(RhiError::InvalidHandle("allocation"))?;
                    let host_data =
                        allocation
                            .host_data
                            .as_mut()
                            .ok_or(RhiError::InvalidArgument(
                                "buffer allocation has no host-visible memory".to_string(),
                            ))?;
                    // SAFETY: `offset + size <= buffer desc size`, which was
                    // validated against the allocation size at creation.
                    Some(unsafe { host_data.as_mut_ptr().add(offset as usize) })
                } else {
                    return Err(RhiError::InvalidArgument(
                        "buffer has no host-visible memory".to_string(),
                    ));
                }
            } else {
                None
            }
        };
        let ptr = if let Some(backend) = &self.backend_device {
            match backend.map_buffer(handle, offset, size) {
                Ok(ptr) if !ptr.is_null() => ptr,
                Ok(_) => {
                    if let Some(buffer) = self.lock_state().buffers.get_mut(handle) {
                        buffer.mapped = false;
                    }
                    return Err(RhiError::BackendInitFailed(
                        "backend returned a null mapped pointer".to_string(),
                    ));
                }
                Err(error) => {
                    if let Some(buffer) = self.lock_state().buffers.get_mut(handle) {
                        buffer.mapped = false;
                    }
                    return Err(error);
                }
            }
        } else {
            null_mapped_ptr.expect("null backend path computed a host pointer")
        };
        Ok(MappedBuffer {
            device: self,
            handle,
            offset,
            len,
            ptr,
        })
    }

    pub(crate) fn unmap_buffer_inner(&self, handle: BufferHandle) -> Result<(), RhiError> {
        {
            let mut state = self.lock_state();
            let buffer = state
                .buffers
                .get_mut(handle)
                .ok_or(RhiError::InvalidHandle("buffer"))?;
            if !buffer.mapped {
                return Err(RhiError::InvalidArgument(
                    "buffer is not mapped".to_string(),
                ));
            }
            buffer.mapped = false;
        }
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.unmap_buffer(handle)
        {
            if let Some(buffer) = self.lock_state().buffers.get_mut(handle) {
                buffer.mapped = true;
            }
            return Err(error);
        }
        Ok(())
    }
}
