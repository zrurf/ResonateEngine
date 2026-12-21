//! Large-world integer cell coordinates
//!
//! A world position is a `CellCoord` (i64 grid coordinates) plus a local offset `Vec3`.
//! Cell size is a power of two (256 meters by default); local offsets stay normalized to `[0, cell_size)`.

use crate::error::MathError;
use crate::vector::Vec3;

/// Default cell size in meters.
pub const DEFAULT_CELL_SIZE: f64 = 256.0;

/// Canonical byte length of `WorldPosition`: three i64 cell coordinates plus three f32 local offsets.
pub const WORLD_POSITION_CANONICAL_BYTES: usize = 36;

/// World grid configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellGrid {
    cell_size: f64,
}

impl CellGrid {
    /// Create a grid; cell size must be a finite positive power of two.
    pub fn new(cell_size: f64) -> Result<Self, MathError> {
        if !cell_size.is_finite() {
            return Err(MathError::NonFinite);
        }
        if cell_size <= 0.0 || cell_size > f32::MAX as f64 {
            return Err(MathError::InvalidArgument(
                "cell_size must be a positive power of two representable in f32",
            ));
        }
        let bits = cell_size.to_bits();
        let exponent = (bits >> 52) & 0x7ff;
        let mantissa = bits & ((1u64 << 52) - 1);
        if exponent == 0 || exponent == 0x7ff || mantissa != 0 {
            return Err(MathError::InvalidArgument(
                "cell_size must be a power of two",
            ));
        }
        Ok(Self { cell_size })
    }

    #[inline]
    pub const fn cell_size(self) -> f64 {
        self.cell_size
    }
}

impl Default for CellGrid {
    fn default() -> Self {
        Self {
            cell_size: DEFAULT_CELL_SIZE,
        }
    }
}

/// Three-dimensional integer cell coordinates, 24 bytes, align 8.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CellCoord {
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

impl CellCoord {
    pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

    #[inline]
    pub const fn new(x: i64, y: i64, z: i64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        Some(Self {
            x: self.x.checked_add(rhs.x)?,
            y: self.y.checked_add(rhs.y)?,
            z: self.z.checked_add(rhs.z)?,
        })
    }

    #[inline]
    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        Some(Self {
            x: self.x.checked_sub(rhs.x)?,
            y: self.y.checked_sub(rhs.y)?,
            z: self.z.checked_sub(rhs.z)?,
        })
    }
}

/// Cell coordinates plus a local offset, 40 bytes, align 8 (`local` at offset 24).
///
/// Unnormalized values must be passed through [`WorldPosition::canonicalize`] before comparison or encoding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldPosition {
    pub cell: CellCoord,
    pub local: Vec3,
}

impl WorldPosition {
    #[inline]
    pub const fn new(cell: CellCoord, local: Vec3) -> Self {
        Self { cell, local }
    }

    #[inline]
    pub const fn origin() -> Self {
        Self {
            cell: CellCoord::ZERO,
            local: Vec3::ZERO,
        }
    }

    /// Normalize the local offset into `[0, cell_size)`; negative coordinates floor into the lower cell.
    pub fn canonicalize(self, grid: CellGrid) -> Result<Self, MathError> {
        if !self.local.is_finite() {
            return Err(MathError::NonFinite);
        }
        Self::from_cell_and_local_f64(
            self.cell,
            self.local.x as f64,
            self.local.y as f64,
            self.local.z as f64,
            grid,
        )
    }

    /// Construct and normalize a world position from global f64 coordinates.
    pub fn from_global_f64(x: f64, y: f64, z: f64, grid: CellGrid) -> Result<Self, MathError> {
        Self::from_cell_and_local_f64(CellCoord::ZERO, x, y, z, grid)
    }

    /// Add a local delta to this position and normalize the result.
    pub fn checked_add(self, delta: Vec3, grid: CellGrid) -> Result<Self, MathError> {
        if !delta.is_finite() {
            return Err(MathError::NonFinite);
        }
        Self::from_cell_and_local_f64(
            self.cell,
            self.local.x as f64 + delta.x as f64,
            self.local.y as f64 + delta.y as f64,
            self.local.z as f64 + delta.z as f64,
            grid,
        )
    }

    /// Compute the relative position `self - other` in f64 without compressing absolute coordinates to f32.
    pub fn relative_to_f64(
        self,
        other: &WorldPosition,
        grid: CellGrid,
    ) -> Result<[f64; 3], MathError> {
        let size = grid.cell_size;
        let axis =
            |a_cell: i64, b_cell: i64, a_local: f32, b_local: f32| -> Result<f64, MathError> {
                let delta_cells = a_cell.checked_sub(b_cell).ok_or(MathError::Overflow)?;
                let value = delta_cells as f64 * size + (a_local as f64 - b_local as f64);
                if !value.is_finite() {
                    return Err(MathError::Overflow);
                }
                Ok(value)
            };
        Ok([
            axis(self.cell.x, other.cell.x, self.local.x, other.local.x)?,
            axis(self.cell.y, other.cell.y, self.local.y, other.local.y)?,
            axis(self.cell.z, other.cell.z, self.local.z, other.local.z)?,
        ])
    }

    /// Compute the relative position `self - other` in f32.
    pub fn relative_to(self, other: &WorldPosition, grid: CellGrid) -> Result<Vec3, MathError> {
        let [x, y, z] = self.relative_to_f64(other, grid)?;
        let v = Vec3::new(x as f32, y as f32, z as f32);
        if !v.is_finite() {
            return Err(MathError::Overflow);
        }
        Ok(v)
    }

    /// Linearly interpolate between two positions and normalize; `t = 0` returns `self`.
    pub fn lerp(self, other: &WorldPosition, t: f32, grid: CellGrid) -> Result<Self, MathError> {
        if !t.is_finite() {
            return Err(MathError::NonFinite);
        }
        let delta = other.relative_to_f64(&self, grid)?;
        let t64 = t as f64;
        Self::from_cell_and_local_f64(
            self.cell,
            self.local.x as f64 + delta[0] * t64,
            self.local.y as f64 + delta[1] * t64,
            self.local.z as f64 + delta[2] * t64,
            grid,
        )
    }

    /// Write the canonical 36-byte encoding: little-endian i64 cell coordinates followed by normalized little-endian f32 local offsets.
    pub fn canonical_bytes(
        self,
        grid: CellGrid,
    ) -> Result<[u8; WORLD_POSITION_CANONICAL_BYTES], MathError> {
        let p = self.canonicalize(grid)?;
        let mut out = [0u8; WORLD_POSITION_CANONICAL_BYTES];
        out[0..8].copy_from_slice(&p.cell.x.to_le_bytes());
        out[8..16].copy_from_slice(&p.cell.y.to_le_bytes());
        out[16..24].copy_from_slice(&p.cell.z.to_le_bytes());
        let normalize_zero = |v: f32| if v == 0.0 { 0.0 } else { v };
        out[24..28].copy_from_slice(&normalize_zero(p.local.x).to_le_bytes());
        out[28..32].copy_from_slice(&normalize_zero(p.local.y).to_le_bytes());
        out[32..36].copy_from_slice(&normalize_zero(p.local.z).to_le_bytes());
        Ok(out)
    }

    fn from_cell_and_local_f64(
        base_cell: CellCoord,
        lx: f64,
        ly: f64,
        lz: f64,
        grid: CellGrid,
    ) -> Result<Self, MathError> {
        if !lx.is_finite() || !ly.is_finite() || !lz.is_finite() {
            return Err(MathError::NonFinite);
        }
        let size = grid.cell_size;
        let size_f32 = size as f32;
        let mut cell = base_cell;
        let values = [lx, ly, lz];
        let mut locals = [0.0f32; 3];
        for (index, value) in values.into_iter().enumerate() {
            let delta = (value / size).floor();
            const I64_MIN_F: f64 = -9_223_372_036_854_775_808.0;
            const I64_MAX_PLUS_ONE_F: f64 = 9_223_372_036_854_775_808.0;
            if !(I64_MIN_F..I64_MAX_PLUS_ONE_F).contains(&delta) {
                return Err(MathError::Overflow);
            }
            let delta_cells = delta as i64;
            let mut local = value - delta * size;
            let mut carry = delta_cells;
            if local < 0.0 {
                local += size;
                carry = carry.checked_sub(1).ok_or(MathError::Overflow)?;
            } else if local >= size {
                local -= size;
                carry = carry.checked_add(1).ok_or(MathError::Overflow)?;
            }
            let mut local_f32 = local as f32;
            if !local_f32.is_finite() {
                return Err(MathError::Overflow);
            }
            if local_f32 >= size_f32 {
                local_f32 -= size_f32;
                carry = carry.checked_add(1).ok_or(MathError::Overflow)?;
            }
            if local_f32 < 0.0 {
                local_f32 += size_f32;
                carry = carry.checked_sub(1).ok_or(MathError::Overflow)?;
            }
            if local_f32 == 0.0 {
                local_f32 = 0.0;
            }
            locals[index] = local_f32;
            let new_axis = add_checked_axis(cell, index, carry)?;
            set_cell_axis(&mut cell, index, new_axis)?;
        }
        Ok(Self {
            cell,
            local: Vec3::new(locals[0], locals[1], locals[2]),
        })
    }
}

fn add_checked_axis(cell: CellCoord, index: usize, delta: i64) -> Result<i64, MathError> {
    let axis = match index {
        0 => cell.x,
        1 => cell.y,
        _ => cell.z,
    };
    axis.checked_add(delta).ok_or(MathError::Overflow)
}

fn set_cell_axis(cell: &mut CellCoord, index: usize, value: i64) -> Result<(), MathError> {
    match index {
        0 => cell.x = value,
        1 => cell.y = value,
        2 => cell.z = value,
        _ => return Err(MathError::InvalidArgument("invalid axis index")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_requires_power_of_two() {
        assert!(CellGrid::new(256.0).is_ok());
        assert!(CellGrid::new(0.0).is_err());
        assert!(CellGrid::new(-256.0).is_err());
        assert!(CellGrid::new(100.0).is_err());
        assert_eq!(CellGrid::default().cell_size(), DEFAULT_CELL_SIZE);
    }

    #[test]
    fn canonicalizes_negative_local() {
        let grid = CellGrid::default();
        let p = WorldPosition::new(CellCoord::ZERO, Vec3::new(-1.0, 0.0, 0.0));
        let c = p.canonicalize(grid).unwrap();
        assert_eq!(c.cell, CellCoord::new(-1, 0, 0));
        assert_eq!(c.local.x, 255.0);
        assert_eq!(c.local.y, 0.0);
        assert_eq!(c.local.z, 0.0);
    }

    #[test]
    fn cross_cell_add_and_relative() {
        let grid = CellGrid::default();
        let p = WorldPosition::new(CellCoord::ZERO, Vec3::new(255.0, 0.0, 0.0));
        let next = p.checked_add(Vec3::new(2.0, 0.0, 0.0), grid).unwrap();
        assert_eq!(next.cell, CellCoord::new(1, 0, 0));
        assert_eq!(next.local.x, 1.0);
        let rel = next.relative_to(&p, grid).unwrap();
        assert!((rel.x - 2.0).abs() < 1e-4);

        let a = WorldPosition::new(CellCoord::new(-507, -486, 282), Vec3::ZERO);
        let b = WorldPosition::new(CellCoord::ZERO, Vec3::ZERO);
        let d = b.relative_to_f64(&a, grid).unwrap();
        assert_eq!(d[0], 507.0 * 256.0);
        assert_eq!(d[1], 486.0 * 256.0);
        assert_eq!(d[2], -282.0 * 256.0);
    }

    #[test]
    fn preserves_millimeter_delta_far_from_origin() {
        let grid = CellGrid::default();
        let base = WorldPosition::from_global_f64(100_000.0, 0.0, 0.0, grid).unwrap();
        let shifted = base.checked_add(Vec3::new(0.001, 0.0, 0.0), grid).unwrap();
        let delta = shifted.relative_to_f64(&base, grid).unwrap()[0];
        assert!((delta - 0.001).abs() < 1e-4, "delta = {delta}");
        assert_eq!(100_000.0f32 + 0.001, 100_000.0f32);
    }

    #[test]
    fn lerp_across_cell_boundary() {
        let grid = CellGrid::default();
        let a = WorldPosition::new(CellCoord::ZERO, Vec3::new(255.0, 0.0, 0.0));
        let b = WorldPosition::new(CellCoord::new(1, 0, 0), Vec3::new(1.0, 0.0, 0.0));
        let p = a.lerp(&b, 0.5, grid).unwrap();
        assert_eq!(p.cell, CellCoord::new(1, 0, 0));
        assert_eq!(p.local.x, 0.0);

        let c1 = WorldPosition::new(CellCoord::ZERO, Vec3::new(0.0, 0.0, 0.0));
        let c2 = WorldPosition::new(CellCoord::new(1, 0, 0), Vec3::new(0.0, 0.0, 0.0));
        let mid = c1.lerp(&c2, 0.5, grid).unwrap();
        assert_eq!(mid.cell, CellCoord::ZERO);
        assert_eq!(mid.local.x, 128.0);
    }

    #[test]
    fn canonical_bytes_normalize_negative_zero() {
        let grid = CellGrid::default();
        let p = WorldPosition::new(CellCoord::new(1, -2, 3), Vec3::new(-0.0, 0.0, -0.0));
        let bytes = p.canonical_bytes(grid).unwrap();
        assert_eq!(bytes.len(), WORLD_POSITION_CANONICAL_BYTES);
        assert_eq!(&bytes[24..36], &[0u8; 12]);
        let q = WorldPosition::new(CellCoord::new(1, -2, 3), Vec3::new(4.0, 0.0, 0.0));
        assert_ne!(bytes, q.canonical_bytes(grid).unwrap());
    }

    #[test]
    fn non_finite_rejected() {
        let grid = CellGrid::default();
        let p = WorldPosition::new(CellCoord::ZERO, Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(p.canonicalize(grid), Err(MathError::NonFinite));
    }
}
