//! Engine math and spatial foundations
//!
//! Fixed-layout f32 storage types, column-major matrices and quaternions, Z-up right-handed camera and
//! reverse-Z projections, integer cell world coordinates, and 64-bit fixed-point numbers. All types
//! follow the engine convention: +X right, +Y back, +Z up, model forward -Y.

mod error;
mod fixed;
mod geometry;
mod matrix;
mod projection;
mod quaternion;
mod transform;
mod vector;
mod world;

pub use error::MathError;
pub use fixed::Fixed64;
pub use geometry::{Aabb, Ray, Sphere};
pub use matrix::{Mat3, Mat4};
pub use projection::{look_at_rh_zup, orthographic_rh_reverse_z, perspective_rh_reverse_z};
pub use quaternion::Quat;
pub use transform::Transform;
pub use vector::{Vec2, Vec3, Vec4};
pub use world::{
    CellCoord, CellGrid, DEFAULT_CELL_SIZE, WORLD_POSITION_CANONICAL_BYTES, WorldPosition,
};

// Storage layouts are frozen as an engine ABI contract matching schema layout and C# layout checks.
const _: () = {
    use core::mem::{align_of, offset_of, size_of};

    assert!(size_of::<Vec2>() == 8 && align_of::<Vec2>() == 4);
    assert!(size_of::<Vec3>() == 12 && align_of::<Vec3>() == 4);
    assert!(size_of::<Vec4>() == 16 && align_of::<Vec4>() == 4);
    assert!(size_of::<Quat>() == 16 && align_of::<Quat>() == 4);
    assert!(size_of::<Mat3>() == 36 && align_of::<Mat3>() == 4);
    assert!(size_of::<Mat4>() == 64 && align_of::<Mat4>() == 4);
    assert!(size_of::<Aabb>() == 24 && align_of::<Aabb>() == 4);
    assert!(size_of::<Sphere>() == 16 && align_of::<Sphere>() == 4);
    assert!(size_of::<Ray>() == 24 && align_of::<Ray>() == 4);
    assert!(size_of::<Fixed64>() == 8 && align_of::<Fixed64>() == 8);
    assert!(size_of::<CellCoord>() == 24 && align_of::<CellCoord>() == 8);
    assert!(size_of::<WorldPosition>() == 40 && align_of::<WorldPosition>() == 8);
    assert!(offset_of!(WorldPosition, local) == 24);
};
