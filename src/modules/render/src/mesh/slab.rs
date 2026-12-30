//! Persistent vertex/index slab allocator shared by scene meshes.
//!
//! Meshes are packed into two long-lived upload buffers so every scene pass can
//! bind one vertex buffer and one index buffer for all draws. Allocations track
//! vertex and index offsets in element units; freed ranges are reused by later
//! uploads. Growth rebuilds both slabs from the CPU mirror while the previous
//! buffers stay alive until renderer shutdown, so a frame that still references
//! an old slab is never handed a destroyed buffer.

use std::collections::BTreeMap;

use resonate_rhi::{
    AccessFlags, BufferDesc, BufferHandle, BufferState, BufferUsage, Device, MemoryKind,
    PipelineStage, RhiError,
};
use thiserror::Error;

use super::artifact::{RawMesh, RawVertex};

/// Initial vertex capacity of a new mesh slab.
pub const MESH_SLAB_INITIAL_VERTEX_CAPACITY: u32 = 4096;
/// Initial index capacity of a new mesh slab.
pub const MESH_SLAB_INITIAL_INDEX_CAPACITY: u32 = 8192;

/// Errors from mesh slab validation, allocation, or GPU buffer creation.
#[derive(Debug, Error)]
pub enum MeshSlabError {
    #[error(transparent)]
    Rhi(#[from] RhiError),
    #[error("mesh slab capacity error: {0}")]
    Capacity(String),
    #[error("mesh slab mesh error: {0}")]
    Mesh(String),
}

/// Byte and element offsets of one mesh inside the shared slab buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshSlabAllocation {
    /// First vertex in the slab, in vertices.
    pub vertex_offset: u32,
    /// Vertex count.
    pub vertex_count: u32,
    /// First index in the slab, in u32 indices.
    pub index_offset: u32,
    /// Index count.
    pub index_count: u32,
}

impl MeshSlabAllocation {
    pub const fn vertex_byte_offset(self) -> u64 {
        self.vertex_offset as u64 * RawVertex::BYTES as u64
    }

    pub const fn index_byte_offset(self) -> u64 {
        self.index_offset as u64 * 4
    }
}

/// Result of an upload, including whether the slab buffers were rebuilt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshSlabUpload {
    pub allocation: MeshSlabAllocation,
    /// True when every allocation's offset may have changed because the slab
    /// was grown and repacked.
    pub rebuilt: bool,
}

/// Vertex/index slab allocator for raw meshes.
#[derive(Debug)]
pub struct MeshSlab {
    vertex_buffer: BufferHandle,
    index_buffer: BufferHandle,
    vertex_capacity: u32,
    index_capacity: u32,
    /// CPU mirror of the vertex slab, `vertex_capacity * RawVertex::BYTES`.
    vertex_data: Vec<u8>,
    /// CPU mirror of the index slab, `index_capacity * 4`.
    index_data: Vec<u8>,
    allocations: BTreeMap<u64, MeshSlabAllocation>,
    /// Buffers replaced by a growth, destroyed only with the slab.
    retired: Vec<BufferHandle>,
}

impl MeshSlab {
    /// Create an empty slab with default initial capacities.
    pub fn new(device: &Device) -> Result<Self, MeshSlabError> {
        Self::with_capacity(
            device,
            MESH_SLAB_INITIAL_VERTEX_CAPACITY,
            MESH_SLAB_INITIAL_INDEX_CAPACITY,
        )
    }

    /// Create an empty slab with explicit capacities (clamped to at least one
    /// element each).
    pub fn with_capacity(
        device: &Device,
        vertex_capacity: u32,
        index_capacity: u32,
    ) -> Result<Self, MeshSlabError> {
        let vertex_capacity = vertex_capacity.max(1);
        let index_capacity = index_capacity.max(1);
        let vertex_buffer = device.create_buffer(slab_buffer_desc(
            vertex_capacity as u64 * RawVertex::BYTES as u64,
            BufferUsage::VERTEX,
        ))?;
        let index_buffer = match device.create_buffer(slab_buffer_desc(
            index_capacity as u64 * 4,
            BufferUsage::INDEX,
        )) {
            Ok(buffer) => buffer,
            Err(error) => {
                let _ = device.destroy_buffer(vertex_buffer);
                return Err(error.into());
            }
        };
        Ok(Self {
            vertex_buffer,
            index_buffer,
            vertex_capacity,
            index_capacity,
            vertex_data: vec![0u8; vertex_capacity as usize * RawVertex::BYTES],
            index_data: vec![0u8; index_capacity as usize * 4],
            allocations: BTreeMap::new(),
            retired: Vec::new(),
        })
    }

    pub fn vertex_buffer(&self) -> BufferHandle {
        self.vertex_buffer
    }

    pub fn index_buffer(&self) -> BufferHandle {
        self.index_buffer
    }

    pub fn vertex_capacity(&self) -> u32 {
        self.vertex_capacity
    }

    pub fn index_capacity(&self) -> u32 {
        self.index_capacity
    }

    pub fn len(&self) -> usize {
        self.allocations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.allocations.is_empty()
    }

    pub fn contains(&self, asset_id: u64) -> bool {
        self.allocations.contains_key(&asset_id)
    }

    pub fn allocation(&self, asset_id: u64) -> Option<MeshSlabAllocation> {
        self.allocations.get(&asset_id).copied()
    }

    pub fn allocations(&self) -> impl Iterator<Item = (u64, MeshSlabAllocation)> + '_ {
        self.allocations
            .iter()
            .map(|(asset_id, allocation)| (*asset_id, *allocation))
    }

    /// Upload or replace `asset_id` with `mesh`.
    ///
    /// Replacing an asset allocates a fresh range first and frees the old one
    /// only after the GPU write succeeds, so a failed upload leaves the
    /// previous mesh reachable and intact.
    pub fn upload(
        &mut self,
        device: &Device,
        asset_id: u64,
        mesh: &RawMesh,
    ) -> Result<MeshSlabUpload, MeshSlabError> {
        mesh.validate()
            .map_err(|error| MeshSlabError::Mesh(error.to_string()))?;
        let vertex_count = u32::try_from(mesh.vertex_count())
            .map_err(|_| MeshSlabError::Capacity("mesh vertex count exceeds u32".to_string()))?;
        let index_count = u32::try_from(mesh.index_count())
            .map_err(|_| MeshSlabError::Capacity("mesh index count exceeds u32".to_string()))?;
        let vertex_bytes = encode_vertices(mesh);
        let index_bytes = encode_indices(mesh);
        let old = self.allocations.get(&asset_id).copied();

        if let Some((vertex_offset, index_offset)) =
            self.find_free_ranges(vertex_count, index_count, old)
        {
            write_slab_range(
                device,
                self.vertex_buffer,
                vertex_offset as u64 * RawVertex::BYTES as u64,
                &vertex_bytes,
            )?;
            if let Err(error) = write_slab_range(
                device,
                self.index_buffer,
                index_offset as u64 * 4,
                &index_bytes,
            ) {
                return Err(error.into());
            }
            let vertex_start = vertex_offset as usize * RawVertex::BYTES;
            self.vertex_data[vertex_start..vertex_start + vertex_bytes.len()]
                .copy_from_slice(&vertex_bytes);
            let index_start = index_offset as usize * 4;
            self.index_data[index_start..index_start + index_bytes.len()]
                .copy_from_slice(&index_bytes);
            let allocation = MeshSlabAllocation {
                vertex_offset,
                vertex_count,
                index_offset,
                index_count,
            };
            self.allocations.insert(asset_id, allocation);
            return Ok(MeshSlabUpload {
                allocation,
                rebuilt: false,
            });
        }

        self.rebuild_with(
            device,
            asset_id,
            vertex_count,
            index_count,
            &vertex_bytes,
            &index_bytes,
        )
    }

    /// Remove an asset and let later uploads reuse its ranges.
    pub fn remove(&mut self, asset_id: u64) -> bool {
        self.allocations.remove(&asset_id).is_some()
    }

    /// Destroy the active buffers and any retired buffers from earlier growth.
    pub fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for buffer in [self.vertex_buffer, self.index_buffer]
            .into_iter()
            .chain(self.retired)
        {
            if let Err(error) = device.destroy_buffer(buffer)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn find_free_ranges(
        &self,
        vertex_count: u32,
        index_count: u32,
        ignoring: Option<MeshSlabAllocation>,
    ) -> Option<(u32, u32)> {
        let vertex_offset = find_free_range(
            self.vertex_capacity,
            vertex_count,
            &self.ranges(true, ignoring),
        )?;
        let index_offset = find_free_range(
            self.index_capacity,
            index_count,
            &self.ranges(false, ignoring),
        )?;
        Some((vertex_offset, index_offset))
    }

    fn ranges(&self, vertices: bool, ignoring: Option<MeshSlabAllocation>) -> Vec<(u32, u32)> {
        let mut ranges: Vec<(u32, u32)> = self
            .allocations
            .values()
            .copied()
            .filter(|allocation| Some(*allocation) != ignoring)
            .map(|allocation| {
                if vertices {
                    (allocation.vertex_offset, allocation.vertex_count)
                } else {
                    (allocation.index_offset, allocation.index_count)
                }
            })
            .collect();
        ranges.sort_unstable_by_key(|range| range.0);
        ranges
    }

    fn rebuild_with(
        &mut self,
        device: &Device,
        asset_id: u64,
        vertex_count: u32,
        index_count: u32,
        vertex_bytes: &[u8],
        index_bytes: &[u8],
    ) -> Result<MeshSlabUpload, MeshSlabError> {
        let mut packed: Vec<(u64, MeshSlabAllocation)> = self
            .allocations
            .iter()
            .filter(|(id, _)| **id != asset_id)
            .map(|(id, allocation)| (*id, *allocation))
            .collect();
        // Reserve a packed range for the new mesh at the end.
        let mut vertex_cursor = 0u32;
        let mut index_cursor = 0u32;
        let mut new_allocations: Vec<(u64, MeshSlabAllocation)> =
            Vec::with_capacity(packed.len() + 1);
        for (id, allocation) in packed.drain(..) {
            let next = MeshSlabAllocation {
                vertex_offset: vertex_cursor,
                vertex_count: allocation.vertex_count,
                index_offset: index_cursor,
                index_count: allocation.index_count,
            };
            vertex_cursor = vertex_cursor
                .checked_add(next.vertex_count)
                .ok_or_else(|| MeshSlabError::Capacity("vertex slab overflow".to_string()))?;
            index_cursor = index_cursor
                .checked_add(next.index_count)
                .ok_or_else(|| MeshSlabError::Capacity("index slab overflow".to_string()))?;
            new_allocations.push((id, next));
        }
        let new_allocation = MeshSlabAllocation {
            vertex_offset: vertex_cursor,
            vertex_count,
            index_offset: index_cursor,
            index_count,
        };
        let required_vertices = vertex_cursor
            .checked_add(vertex_count)
            .ok_or_else(|| MeshSlabError::Capacity("vertex slab overflow".to_string()))?;
        let required_indices = index_cursor
            .checked_add(index_count)
            .ok_or_else(|| MeshSlabError::Capacity("index slab overflow".to_string()))?;
        let new_vertex_capacity = grow_capacity(
            self.vertex_capacity,
            required_vertices,
            RawVertex::BYTES,
            device,
        )?;
        let new_index_capacity = grow_capacity(self.index_capacity, required_indices, 4, device)?;

        let mut new_vertex_data = vec![0u8; new_vertex_capacity as usize * RawVertex::BYTES];
        let mut new_index_data = vec![0u8; new_index_capacity as usize * 4];
        for (id, next) in &new_allocations {
            let Some(previous) = self.allocations.get(id) else {
                continue;
            };
            let vertex_source = previous.vertex_offset as usize * RawVertex::BYTES;
            let vertex_len = previous.vertex_count as usize * RawVertex::BYTES;
            let vertex_dest = next.vertex_offset as usize * RawVertex::BYTES;
            new_vertex_data[vertex_dest..vertex_dest + vertex_len]
                .copy_from_slice(&self.vertex_data[vertex_source..vertex_source + vertex_len]);
            let index_source = previous.index_offset as usize * 4;
            let index_len = previous.index_count as usize * 4;
            let index_dest = next.index_offset as usize * 4;
            new_index_data[index_dest..index_dest + index_len]
                .copy_from_slice(&self.index_data[index_source..index_source + index_len]);
        }
        let new_vertex_offset = new_allocation.vertex_offset as usize * RawVertex::BYTES;
        new_vertex_data[new_vertex_offset..new_vertex_offset + vertex_bytes.len()]
            .copy_from_slice(vertex_bytes);
        let new_index_offset = new_allocation.index_offset as usize * 4;
        new_index_data[new_index_offset..new_index_offset + index_bytes.len()]
            .copy_from_slice(index_bytes);

        let new_vertex_buffer = device.create_buffer(slab_buffer_desc(
            new_vertex_capacity as u64 * RawVertex::BYTES as u64,
            BufferUsage::VERTEX,
        ))?;
        let new_index_buffer = match device.create_buffer(slab_buffer_desc(
            new_index_capacity as u64 * 4,
            BufferUsage::INDEX,
        )) {
            Ok(buffer) => buffer,
            Err(error) => {
                let _ = device.destroy_buffer(new_vertex_buffer);
                return Err(error.into());
            }
        };
        let upload = (|| -> Result<(), RhiError> {
            write_slab_range(device, new_vertex_buffer, 0, &new_vertex_data)?;
            write_slab_range(device, new_index_buffer, 0, &new_index_data)
        })();
        if let Err(error) = upload {
            let _ = device.destroy_buffer(new_index_buffer);
            let _ = device.destroy_buffer(new_vertex_buffer);
            return Err(error.into());
        }

        let old_vertex_buffer = std::mem::replace(&mut self.vertex_buffer, new_vertex_buffer);
        let old_index_buffer = std::mem::replace(&mut self.index_buffer, new_index_buffer);
        self.retired.push(old_vertex_buffer);
        self.retired.push(old_index_buffer);
        self.vertex_capacity = new_vertex_capacity;
        self.index_capacity = new_index_capacity;
        self.vertex_data = new_vertex_data;
        self.index_data = new_index_data;
        self.allocations.clear();
        for (id, allocation) in new_allocations {
            self.allocations.insert(id, allocation);
        }
        self.allocations.insert(asset_id, new_allocation);
        Ok(MeshSlabUpload {
            allocation: new_allocation,
            rebuilt: true,
        })
    }
}

fn slab_buffer_desc(size: u64, usage: BufferUsage) -> BufferDesc {
    BufferDesc {
        size,
        usage,
        memory: MemoryKind::Upload,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

fn find_free_range(capacity: u32, count: u32, ranges: &[(u32, u32)]) -> Option<u32> {
    if count == 0 || count > capacity {
        return None;
    }
    let mut cursor = 0u32;
    for &(offset, length) in ranges {
        if offset > cursor && offset - cursor >= count {
            return Some(cursor);
        }
        let end = offset.saturating_add(length);
        if end > cursor {
            cursor = end;
        }
    }
    if capacity > cursor && capacity - cursor >= count {
        Some(cursor)
    } else {
        None
    }
}

fn grow_capacity(
    current: u32,
    required: u32,
    element_bytes: usize,
    device: &Device,
) -> Result<u32, MeshSlabError> {
    if required == 0 {
        return Ok(current.max(1));
    }
    let mut capacity = current.max(1);
    while capacity < required {
        let doubled = capacity
            .checked_mul(2)
            .ok_or_else(|| MeshSlabError::Capacity("slab capacity overflow".to_string()))?;
        capacity = doubled;
    }
    let bytes = capacity as u64 * element_bytes as u64;
    let max_bytes = device.caps().limits.max_buffer_size;
    if bytes > max_bytes {
        let required_bytes = required as u64 * element_bytes as u64;
        if required_bytes <= max_bytes {
            return Ok(required);
        }
        return Err(MeshSlabError::Capacity(format!(
            "required {required_bytes} bytes exceeds the device buffer limit {max_bytes}"
        )));
    }
    Ok(capacity)
}

fn write_slab_range(
    device: &Device,
    buffer: BufferHandle,
    offset: u64,
    data: &[u8],
) -> Result<(), RhiError> {
    if data.is_empty() {
        return Ok(());
    }
    let mut mapping = device.map_buffer(buffer, offset, data.len() as u64)?;
    mapping.copy_from_slice(data);
    mapping.flush()
}

fn encode_vertices(mesh: &RawMesh) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(mesh.vertex_count() * RawVertex::BYTES);
    for vertex in &mesh.vertices {
        for value in vertex.position {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in vertex.normal {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in vertex.uv {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in vertex.tangent {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes
}

fn encode_indices(mesh: &RawMesh) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(mesh.index_count() * 4);
    for index in &mesh.indices {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use resonate_rhi::{DeviceDesc, Instance, QueueKind};

    use super::*;

    fn triangle(x: f32) -> RawMesh {
        RawMesh::new(
            vec![
                RawVertex {
                    position: [x, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
                RawVertex {
                    position: [x + 1.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
                RawVertex {
                    position: [x, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
            ],
            vec![0, 1, 2],
        )
        .unwrap()
    }

    #[test]
    fn upload_reuses_freed_ranges_and_rebuilds_on_growth() {
        let instance = Instance::new(Default::default()).unwrap();
        let device = instance.create_device(0, DeviceDesc::default()).unwrap();
        let queue = device.create_queue(QueueKind::Graphics).unwrap();
        let _ = queue;
        let mut slab = MeshSlab::with_capacity(&device, 8, 8).unwrap();
        let first = slab.upload(&device, 1, &triangle(0.0)).unwrap();
        assert!(!first.rebuilt);
        let second = slab.upload(&device, 2, &triangle(1.0)).unwrap();
        assert!(!second.rebuilt);
        assert_ne!(
            first.allocation.vertex_offset,
            second.allocation.vertex_offset
        );
        assert!(slab.remove(1));
        let reused = slab.upload(&device, 3, &triangle(2.0)).unwrap();
        assert!(!reused.rebuilt);
        assert_eq!(
            reused.allocation.vertex_offset,
            first.allocation.vertex_offset
        );
        assert_eq!(
            reused.allocation.index_offset,
            first.allocation.index_offset
        );
        // A mesh larger than the remaining slab triggers growth and repacking;
        // every existing asset keeps a valid allocation.
        let big = RawMesh::new(
            (0..12)
                .map(|index| RawVertex {
                    position: [index as f32, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                })
                .collect(),
            (0..30).map(|index| index % 12).collect(),
        )
        .unwrap();
        let grown = slab.upload(&device, 4, &big).unwrap();
        assert!(grown.rebuilt);
        assert!(slab.vertex_capacity() >= 12 + 3 * 3);
        assert!(slab.contains(2));
        assert!(slab.contains(3));
        assert!(slab.contains(4));
        slab.destroy(&device).unwrap();
        device.destroy_queue(queue).unwrap();
    }

    #[test]
    fn failed_replace_leaves_previous_allocation_intact() {
        let instance = Instance::new(Default::default()).unwrap();
        let device = instance.create_device(0, DeviceDesc::default()).unwrap();
        let mut slab = MeshSlab::with_capacity(&device, 8, 8).unwrap();
        let original = slab.upload(&device, 1, &triangle(0.0)).unwrap();
        let invalid = RawMesh {
            vertices: Vec::new(),
            indices: vec![0],
        };
        assert!(matches!(
            slab.upload(&device, 1, &invalid),
            Err(MeshSlabError::Mesh(_))
        ));
        assert_eq!(slab.allocation(1), Some(original.allocation));
        slab.destroy(&device).unwrap();
    }
}
