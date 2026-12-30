use std::fs;
use std::path::Path;
use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetKindDescriptor, AssetKindRegistry,
    CookedPayloadDecoder, DecodedPayload, decode_rasset, encode_rasset,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::binary::{Reader, Writer};

/// Semantic asset kind ID for cooked raw meshes.
pub const COOKED_MESH_KIND: &str = "resonate.mesh";
/// Payload format ID for cooked raw meshes.
pub const COOKED_MESH_FORMAT: &str = "resonate.mesh.raw";
/// Current cooked raw mesh payload format version.
pub const COOKED_MESH_FORMAT_VERSION: u32 = 1;
/// Magic prefix of the kind-owned raw mesh payload.
pub const COOKED_MESH_PAYLOAD_MAGIC: [u8; 8] = *b"RMSH\0\0\0\0";

/// Errors from raw mesh source parsing and cooked payload decoding.
#[derive(Debug, Error)]
pub enum RawMeshError {
    #[error("I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("invalid mesh source: {0}")]
    Source(String),
    #[error("invalid mesh payload: {0}")]
    Payload(String),
    #[error("asset container error: {0}")]
    Asset(String),
}

/// One interleaved vertex in a cooked raw mesh.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RawVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// World-space tangent basis: xyz is the tangent along +U, w is the
    /// bitangent sign (`cross(normal, tangent) * w` points along +V).
    pub tangent: [f32; 4],
}

impl RawVertex {
    pub const BYTES: usize = 48;
    /// Legacy vertex stride without tangent data, accepted when decoding older payloads.
    pub const LEGACY_BYTES: usize = 32;

    fn validate(&self, index: usize) -> Result<(), RawMeshError> {
        for (label, values) in [
            ("position", self.position.as_slice()),
            ("normal", self.normal.as_slice()),
            ("uv", self.uv.as_slice()),
            ("tangent", self.tangent.as_slice()),
        ] {
            if values.iter().any(|value| !value.is_finite()) {
                return Err(RawMeshError::Source(format!(
                    "vertex {index} {label} contains a non-finite value"
                )));
            }
        }
        let length_sq = self.normal[0] * self.normal[0]
            + self.normal[1] * self.normal[1]
            + self.normal[2] * self.normal[2];
        if length_sq <= 1.0e-12 {
            return Err(RawMeshError::Source(format!(
                "vertex {index} normal is zero-length"
            )));
        }
        let tangent_length_sq = self.tangent[0] * self.tangent[0]
            + self.tangent[1] * self.tangent[1]
            + self.tangent[2] * self.tangent[2];
        if tangent_length_sq <= 1.0e-12 {
            return Err(RawMeshError::Source(format!(
                "vertex {index} tangent is zero-length"
            )));
        }
        Ok(())
    }
}

/// Cooked raw triangle mesh: interleaved position/normal/uv vertices and
/// triangle-list u32 indices.
#[derive(Debug, Clone, PartialEq)]
pub struct RawMesh {
    pub vertices: Vec<RawVertex>,
    pub indices: Vec<u32>,
}

impl RawMesh {
    pub fn new(vertices: Vec<RawVertex>, indices: Vec<u32>) -> Result<Self, RawMeshError> {
        let mesh = Self { vertices, indices };
        mesh.validate()?;
        Ok(mesh)
    }

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn index_count(&self) -> usize {
        self.indices.len()
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Validate structural invariants (finite attributes, valid indices,
    /// triangle-list index count).
    pub fn validate(&self) -> Result<(), RawMeshError> {
        if self.vertices.is_empty() {
            return Err(RawMeshError::Source(
                "mesh must contain at least one vertex".to_string(),
            ));
        }
        if self.indices.is_empty() {
            return Err(RawMeshError::Source(
                "mesh must contain at least one triangle".to_string(),
            ));
        }
        if !self.indices.len().is_multiple_of(3) {
            return Err(RawMeshError::Source(format!(
                "index count {} is not a multiple of 3",
                self.indices.len()
            )));
        }
        for (index, vertex) in self.vertices.iter().enumerate() {
            vertex.validate(index)?;
        }
        for (index, vertex_index) in self.indices.iter().copied().enumerate() {
            if vertex_index as usize >= self.vertices.len() {
                return Err(RawMeshError::Source(format!(
                    "index {index} references vertex {vertex_index}, but mesh has {} vertices",
                    self.vertices.len()
                )));
            }
        }
        let vertex_bytes = self
            .vertices
            .len()
            .checked_mul(RawVertex::BYTES)
            .ok_or_else(|| RawMeshError::Payload("mesh vertex byte size overflow".to_string()))?;
        let index_bytes =
            self.indices.len().checked_mul(4).ok_or_else(|| {
                RawMeshError::Payload("mesh index byte size overflow".to_string())
            })?;
        if vertex_bytes + index_bytes + 16 > MAX_PAYLOAD_BYTES {
            return Err(RawMeshError::Payload(format!(
                "mesh payload exceeds {MAX_PAYLOAD_BYTES} bytes"
            )));
        }
        Ok(())
    }

    /// Encode the kind-owned payload without the `.rasset` shell.
    pub fn to_payload(&self) -> Result<Vec<u8>, RawMeshError> {
        self.validate()?;
        let mut writer = Writer::new();
        writer.bytes(&COOKED_MESH_PAYLOAD_MAGIC);
        writer.u32(self.vertices.len() as u32);
        writer.u32(self.indices.len() as u32);
        for vertex in &self.vertices {
            for value in vertex.position {
                writer.f32(value);
            }
            for value in vertex.normal {
                writer.f32(value);
            }
            for value in vertex.uv {
                writer.f32(value);
            }
            for value in vertex.tangent {
                writer.f32(value);
            }
        }
        for index in &self.indices {
            writer.u32(*index);
        }
        Ok(writer.finish())
    }

    /// Decode a `resonate.mesh.raw` payload without an outer container.
    pub fn from_payload(payload: &[u8]) -> Result<Self, RawMeshError> {
        let mut reader = Reader::new(payload);
        let magic = reader
            .bytes(COOKED_MESH_PAYLOAD_MAGIC.len())
            .map_err(payload_error)?;
        if magic != COOKED_MESH_PAYLOAD_MAGIC {
            return Err(RawMeshError::Payload(
                "raw mesh payload has bad magic".to_string(),
            ));
        }
        let vertex_count = reader.count().map_err(payload_error)?;
        let index_count = reader.count().map_err(payload_error)?;
        if vertex_count == 0 || index_count == 0 || !index_count.is_multiple_of(3) {
            return Err(RawMeshError::Payload(format!(
                "invalid mesh counts: {vertex_count} vertices, {index_count} indices"
            )));
        }
        let index_bytes = index_count
            .checked_mul(4)
            .ok_or_else(|| RawMeshError::Payload("index byte size overflow".to_string()))?;
        let header_bytes = COOKED_MESH_PAYLOAD_MAGIC.len() + 8;
        let expected_for = |vertex_stride: usize| -> Option<usize> {
            vertex_count
                .checked_mul(vertex_stride)
                .and_then(|vertex_bytes| header_bytes.checked_add(vertex_bytes))
                .and_then(|value| value.checked_add(index_bytes))
        };
        let current_expected = expected_for(RawVertex::BYTES)
            .ok_or_else(|| RawMeshError::Payload("mesh payload size overflow".to_string()))?;
        let legacy_expected = expected_for(RawVertex::LEGACY_BYTES)
            .ok_or_else(|| RawMeshError::Payload("mesh payload size overflow".to_string()))?;
        let has_tangents = if payload.len() == current_expected {
            true
        } else if payload.len() == legacy_expected {
            false
        } else {
            return Err(RawMeshError::Payload(format!(
                "payload length {} does not match declared mesh size {current_expected} (or legacy size {legacy_expected})",
                payload.len()
            )));
        };
        if current_expected > MAX_PAYLOAD_BYTES {
            return Err(RawMeshError::Payload(format!(
                "mesh payload exceeds {MAX_PAYLOAD_BYTES} bytes"
            )));
        }
        let mut vertices = Vec::with_capacity(vertex_count);
        for _ in 0..vertex_count {
            let mut position = [0.0f32; 3];
            let mut normal = [0.0f32; 3];
            let mut uv = [0.0f32; 2];
            let mut tangent = [0.0f32; 4];
            for value in &mut position {
                *value = reader.f32().map_err(payload_error)?;
            }
            for value in &mut normal {
                *value = reader.f32().map_err(payload_error)?;
            }
            for value in &mut uv {
                *value = reader.f32().map_err(payload_error)?;
            }
            if has_tangents {
                for value in &mut tangent {
                    *value = reader.f32().map_err(payload_error)?;
                }
            }
            vertices.push(RawVertex {
                position,
                normal,
                uv,
                tangent,
            });
        }
        let mut indices = Vec::with_capacity(index_count);
        for _ in 0..index_count {
            indices.push(reader.u32().map_err(payload_error)?);
        }
        reader.finish().map_err(RawMeshError::Payload)?;
        if !has_tangents {
            compute_tangents(&mut vertices, &indices);
        }
        let mesh = Self { vertices, indices };
        mesh.validate().map_err(|error| match error {
            RawMeshError::Source(message) => RawMeshError::Payload(message),
            other => other,
        })?;
        Ok(mesh)
    }

    /// Encode the mesh into the shared `.rasset` container.
    pub fn to_bytes(&self) -> Result<Vec<u8>, RawMeshError> {
        let payload = self.to_payload()?;
        encode_rasset(COOKED_MESH_FORMAT, COOKED_MESH_FORMAT_VERSION, &payload)
            .map_err(|error| RawMeshError::Asset(error.to_string()))
    }

    /// Decode a `.rasset` file carrying the `resonate.mesh.raw` payload format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RawMeshError> {
        let view = decode_rasset(bytes).map_err(|error| RawMeshError::Asset(error.to_string()))?;
        if view.format_id != COOKED_MESH_FORMAT {
            return Err(RawMeshError::Asset(format!(
                "expected asset format '{COOKED_MESH_FORMAT}', found '{}'",
                view.format_id
            )));
        }
        if view.format_version != COOKED_MESH_FORMAT_VERSION {
            return Err(RawMeshError::Asset(format!(
                "unsupported mesh format version {} (expected {COOKED_MESH_FORMAT_VERSION})",
                view.format_version
            )));
        }
        Self::from_payload(view.payload)
    }

    pub fn content_hash(&self) -> Result<String, RawMeshError> {
        Ok(blake3::hash(&self.to_bytes()?).to_hex().to_string())
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), RawMeshError> {
        let bytes = self.to_bytes()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| RawMeshError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        fs::write(path, bytes).map_err(|error| RawMeshError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }

    pub fn read_from_path(path: &Path) -> Result<Self, RawMeshError> {
        let bytes = fs::read(path).map_err(|error| RawMeshError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::from_bytes(&bytes)
    }
}

const MAX_PAYLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Payload decoder for the `resonate.mesh.raw` kind.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawMeshPayloadDecoder;

impl CookedPayloadDecoder for RawMeshPayloadDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        RawMesh::from_payload(payload)
            .map(|mesh| Box::new(mesh) as DecodedPayload)
            .map_err(|error| AssetError::InvalidCookedPayload {
                format_id: COOKED_MESH_FORMAT.to_string(),
                message: error.to_string(),
            })
    }
}

/// Semantic kind descriptor for `resonate.mesh`.
pub fn mesh_kind_descriptor() -> AssetKindDescriptor {
    AssetKindDescriptor::new(COOKED_MESH_KIND, COOKED_MESH_FORMAT_VERSION)
        .with_format(COOKED_MESH_FORMAT)
}

/// Register the `resonate.mesh` semantic kind.
pub fn register_mesh_kind(registry: &mut AssetKindRegistry) -> Result<(), AssetError> {
    registry.register_builtin(mesh_kind_descriptor())
}

/// Payload format descriptor for `resonate.mesh.raw`.
pub fn mesh_format_descriptor() -> AssetFormatDescriptor {
    AssetFormatDescriptor::new(
        COOKED_MESH_FORMAT,
        COOKED_MESH_FORMAT_VERSION,
        Arc::new(RawMeshPayloadDecoder),
    )
    .with_extension("rasset")
    .with_canonical_extension("rasset")
}

/// Register the `resonate.mesh.raw` payload format.
pub fn register_mesh_format(registry: &mut AssetFormatRegistry) -> Result<(), AssetError> {
    registry.register_builtin(mesh_format_descriptor())
}

#[derive(Debug, Deserialize)]
struct MeshSourceDocument {
    vertices: Vec<MeshSourceVertex>,
    indices: Vec<u32>,
}

#[derive(Debug, Deserialize)]
struct MeshSourceVertex {
    position: Vec<f32>,
    normal: Option<Vec<f32>>,
    uv: Option<Vec<f32>>,
    tangent: Option<Vec<f32>>,
}

fn parse_vector3(label: &str, index: usize, values: Vec<f32>) -> Result<[f32; 3], RawMeshError> {
    if values.len() != 3 {
        return Err(RawMeshError::Source(format!(
            "vertex {index} {label} must have 3 components, found {}",
            values.len()
        )));
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(RawMeshError::Source(format!(
            "vertex {index} {label} contains a non-finite value"
        )));
    }
    Ok([values[0], values[1], values[2]])
}

fn parse_tangent(index: usize, values: Option<Vec<f32>>) -> Result<[f32; 4], RawMeshError> {
    let Some(values) = values else {
        return Ok([0.0; 4]);
    };
    if values.len() != 4 || values.iter().any(|value| !value.is_finite()) {
        return Err(RawMeshError::Source(format!(
            "vertex {index} tangent must have 4 finite components"
        )));
    }
    Ok([values[0], values[1], values[2], values[3]])
}

/// Parse a `.mesh.json` source document into a validated [`RawMesh`].
///
/// Vertex `normal` defaults to `(0, 0, 1)`, `uv` defaults to `(0, 0)` and a
/// missing `tangent` is derived from triangle positions, normals and UVs.
pub fn parse_raw_mesh_json(source: &str) -> Result<RawMesh, RawMeshError> {
    let document: MeshSourceDocument = serde_json::from_str(source)
        .map_err(|error| RawMeshError::Source(format!("JSON decode failed: {error}")))?;
    let mut vertices = Vec::with_capacity(document.vertices.len());
    for (index, vertex) in document.vertices.into_iter().enumerate() {
        let position = parse_vector3("position", index, vertex.position)?;
        let normal = match vertex.normal {
            Some(values) => parse_vector3("normal", index, values)?,
            None => [0.0, 0.0, 1.0],
        };
        let uv = match vertex.uv {
            Some(values) => {
                if values.len() != 2 || values.iter().any(|value| !value.is_finite()) {
                    return Err(RawMeshError::Source(format!(
                        "vertex {index} uv must have 2 finite components"
                    )));
                }
                [values[0], values[1]]
            }
            None => [0.0, 0.0],
        };
        let tangent = parse_tangent(index, vertex.tangent)?;
        vertices.push(RawVertex {
            position,
            normal,
            uv,
            tangent,
        });
    }
    compute_tangents(&mut vertices, &document.indices);
    RawMesh::new(vertices, document.indices)
}

/// Fill vertices whose tangent is zero from triangle positions, normals and UVs.
fn compute_tangents(vertices: &mut [RawVertex], indices: &[u32]) {
    let mut accumulated_tangent = vec![[0.0f32; 3]; vertices.len()];
    let mut accumulated_bitangent = vec![[0.0f32; 3]; vertices.len()];
    for triangle in indices.as_chunks::<3>().0 {
        let i0 = triangle[0] as usize;
        let i1 = triangle[1] as usize;
        let i2 = triangle[2] as usize;
        if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len() {
            continue;
        }
        let p0 = vertices[i0].position;
        let p1 = vertices[i1].position;
        let p2 = vertices[i2].position;
        let uv0 = vertices[i0].uv;
        let uv1 = vertices[i1].uv;
        let uv2 = vertices[i2].uv;
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let duv1 = [uv1[0] - uv0[0], uv1[1] - uv0[1]];
        let duv2 = [uv2[0] - uv0[0], uv2[1] - uv0[1]];
        let determinant = duv1[0] * duv2[1] - duv2[0] * duv1[1];
        if determinant.abs() <= 1.0e-12 {
            continue;
        }
        let reciprocal = 1.0 / determinant;
        let tangent = [
            (e1[0] * duv2[1] - e2[0] * duv1[1]) * reciprocal,
            (e1[1] * duv2[1] - e2[1] * duv1[1]) * reciprocal,
            (e1[2] * duv2[1] - e2[2] * duv1[1]) * reciprocal,
        ];
        let bitangent = [
            (e2[0] * duv1[0] - e1[0] * duv2[0]) * reciprocal,
            (e2[1] * duv1[0] - e1[1] * duv2[0]) * reciprocal,
            (e2[2] * duv1[0] - e1[2] * duv2[0]) * reciprocal,
        ];
        for vertex_index in [i0, i1, i2] {
            for axis in 0..3 {
                accumulated_tangent[vertex_index][axis] += tangent[axis];
                accumulated_bitangent[vertex_index][axis] += bitangent[axis];
            }
        }
    }
    for (index, vertex) in vertices.iter_mut().enumerate() {
        let existing = vertex.tangent;
        let existing_length_sq =
            existing[0] * existing[0] + existing[1] * existing[1] + existing[2] * existing[2];
        if existing_length_sq > 1.0e-12 {
            continue;
        }
        let normal = normalize3(vertex.normal).unwrap_or([0.0, 0.0, 1.0]);
        let accumulated = accumulated_tangent[index];
        let projected = subtract3(accumulated, scale3(normal, dot3(normal, accumulated)));
        if let Some(tangent) = normalize3(projected) {
            let sign = if dot3(cross3(normal, tangent), accumulated_bitangent[index]) < 0.0 {
                -1.0
            } else {
                1.0
            };
            vertex.tangent = [tangent[0], tangent[1], tangent[2], sign];
        } else {
            let axis = if normal[2].abs() < 0.9 {
                [0.0, 0.0, 1.0]
            } else {
                [1.0, 0.0, 0.0]
            };
            let tangent = normalize3(cross3(axis, normal)).unwrap_or([1.0, 0.0, 0.0]);
            vertex.tangent = [tangent[0], tangent[1], tangent[2], 1.0];
        }
    }
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn subtract3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale3(a: [f32; 3], scale: f32) -> [f32; 3] {
    [a[0] * scale, a[1] * scale, a[2] * scale]
}

fn normalize3(value: [f32; 3]) -> Option<[f32; 3]> {
    let length_sq = dot3(value, value);
    if !length_sq.is_finite() || length_sq <= 1.0e-12 {
        return None;
    }
    let inverse_length = length_sq.sqrt().recip();
    Some(scale3(value, inverse_length))
}

fn payload_error(message: String) -> RawMeshError {
    RawMeshError::Payload(message)
}
