//! Built-in transform components and their component byte encoding.
//!
//! Local transforms are stored as ten `f32` values (translation, rotation
//! quaternion xyzw, scale) and world transforms as a column-major 4x4 matrix
//! of sixteen `f32` values. Both use native-endian encoding to match the other
//! built-in scene components.

use resonate_math::{Mat4, Quat, Transform, Vec3, Vec4};
use resonate_schemas::stable_type_id;

/// Number of bytes of a `scene.Transform` component.
pub(crate) const TRANSFORM_BYTES: usize = 40;
/// Number of bytes of a `scene.WorldTransform` component.
pub(crate) const WORLD_TRANSFORM_BYTES: usize = 64;

pub fn transform_type_id() -> u64 {
    stable_type_id("scene.Transform")
}

pub fn world_transform_type_id() -> u64 {
    stable_type_id("scene.WorldTransform")
}

pub(crate) fn encode_transform(transform: &Transform) -> Vec<u8> {
    let values = [
        transform.translation.x,
        transform.translation.y,
        transform.translation.z,
        transform.rotation.x,
        transform.rotation.y,
        transform.rotation.z,
        transform.rotation.w,
        transform.scale.x,
        transform.scale.y,
        transform.scale.z,
    ];
    let mut bytes = Vec::with_capacity(TRANSFORM_BYTES);
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

/// Decode a `scene.Transform` component payload into a local transform.
pub fn local_transform_from_bytes(bytes: &[u8]) -> Option<Transform> {
    decode_transform(bytes)
}

pub(crate) fn decode_transform(bytes: &[u8]) -> Option<Transform> {
    if bytes.len() < TRANSFORM_BYTES {
        return None;
    }
    let value = |index: usize| -> f32 {
        let offset = index * 4;
        f32::from_ne_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    Some(Transform::new(
        Vec3::new(value(0), value(1), value(2)),
        Quat::new(value(3), value(4), value(5), value(6)),
        Vec3::new(value(7), value(8), value(9)),
    ))
}

pub(crate) fn encode_world_matrix(matrix: &Mat4) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(WORLD_TRANSFORM_BYTES);
    for column in matrix.cols {
        for value in [column.x, column.y, column.z, column.w] {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
    bytes
}

pub(crate) fn decode_world_matrix(bytes: &[u8]) -> Option<Mat4> {
    if bytes.len() < WORLD_TRANSFORM_BYTES {
        return None;
    }
    let value = |index: usize| -> f32 {
        let offset = index * 4;
        f32::from_ne_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let column = |base: usize| -> Vec4 {
        Vec4::new(
            value(base),
            value(base + 1),
            value(base + 2),
            value(base + 3),
        )
    };
    Some(Mat4::from_cols(column(0), column(4), column(8), column(12)))
}
