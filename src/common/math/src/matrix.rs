//! Column-major matrices
//!
//! Matrices are stored column-major and multiply column vectors (`v' = M·v`); translation is in the last column of `Mat4`.
//! `Mat3` is 36 bytes and `Mat4` is 64 bytes, both align 4.

use core::ops::Mul;

use crate::MathError;
use crate::quaternion::Quat;
use crate::vector::{Vec3, Vec4};

/// Column-major 3x3 matrix, 36 bytes, align 4.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat3 {
    pub cols: [Vec3; 3],
}

impl Mat3 {
    pub const IDENTITY: Self = Self {
        cols: [
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ],
    };

    #[inline]
    pub const fn from_cols(c0: Vec3, c1: Vec3, c2: Vec3) -> Self {
        Self { cols: [c0, c1, c2] }
    }

    #[inline]
    pub fn transpose(self) -> Self {
        let [c0, c1, c2] = self.cols;
        Self::from_cols(
            Vec3::new(c0.x, c1.x, c2.x),
            Vec3::new(c0.y, c1.y, c2.y),
            Vec3::new(c0.z, c1.z, c2.z),
        )
    }

    #[inline]
    pub fn mul_vec3(self, v: Vec3) -> Vec3 {
        self.cols[0] * v.x + self.cols[1] * v.y + self.cols[2] * v.z
    }

    #[inline]
    pub fn determinant(self) -> f32 {
        self.cols[0].dot(self.cols[1].cross(self.cols[2]))
    }

    /// Matrix inverse; singular or non-finite input returns an error.
    pub fn inverse(self) -> Result<Self, MathError> {
        if !self.is_finite() {
            return Err(MathError::NonFinite);
        }
        let [a, b, c] = self.cols;
        let det = self.determinant();
        let scale = (a.length() * b.length() * c.length()).max(f32::MIN_POSITIVE);
        if !det.is_finite() || det.abs() <= scale * 6.0 * f32::EPSILON {
            return Err(MathError::Singular);
        }
        let inv_det = 1.0 / det;
        let r0 = b.cross(c) * inv_det;
        let r1 = c.cross(a) * inv_det;
        let r2 = a.cross(b) * inv_det;
        Ok(Self::from_cols(
            Vec3::new(r0.x, r1.x, r2.x),
            Vec3::new(r0.y, r1.y, r2.y),
            Vec3::new(r0.z, r1.z, r2.z),
        ))
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.cols.iter().all(|c| c.is_finite())
    }

    /// Convert to a 4x4 matrix with the 3x3 block embedded.
    #[inline]
    pub fn to_mat4(self) -> Mat4 {
        Mat4::from_cols(
            Vec4::from_vec3(self.cols[0], 0.0),
            Vec4::from_vec3(self.cols[1], 0.0),
            Vec4::from_vec3(self.cols[2], 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        )
    }
}

/// Column-major 4x4 matrix, 64 bytes, align 4.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub cols: [Vec4; 4],
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        cols: [
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ],
    };

    #[inline]
    pub const fn from_cols(c0: Vec4, c1: Vec4, c2: Vec4, c3: Vec4) -> Self {
        Self {
            cols: [c0, c1, c2, c3],
        }
    }

    #[inline]
    pub const fn column(&self, index: usize) -> Vec4 {
        self.cols[index]
    }

    /// Compose translation, rotation, and scale as `T · R · S` (scale, then rotate, then translate).
    pub fn from_trs(translation: Vec3, rotation: Quat, scale: Vec3) -> Result<Self, MathError> {
        if !translation.is_finite() || !scale.is_finite() {
            return Err(MathError::NonFinite);
        }
        let r = rotation.to_mat3()?;
        Ok(Self::from_cols(
            Vec4::from_vec3(r.cols[0] * scale.x, 0.0),
            Vec4::from_vec3(r.cols[1] * scale.y, 0.0),
            Vec4::from_vec3(r.cols[2] * scale.z, 0.0),
            Vec4::from_vec3(translation, 1.0),
        ))
    }

    #[inline]
    pub fn mul_vec4(self, v: Vec4) -> Vec4 {
        self.cols[0] * v.x + self.cols[1] * v.y + self.cols[2] * v.z + self.cols[3] * v.w
    }

    /// Transform a point (`w = 1`); meaningful for affine matrices only.
    #[inline]
    pub fn transform_point(self, p: Vec3) -> Vec3 {
        self.mul_vec4(Vec4::from_vec3(p, 1.0)).xyz()
    }

    /// Transform a direction (`w = 0`), unaffected by translation.
    #[inline]
    pub fn transform_direction(self, d: Vec3) -> Vec3 {
        self.mul_vec4(Vec4::from_vec3(d, 0.0)).xyz()
    }

    #[inline]
    pub fn transpose(self) -> Self {
        let [c0, c1, c2, c3] = self.cols;
        Self::from_cols(
            Vec4::new(c0.x, c1.x, c2.x, c3.x),
            Vec4::new(c0.y, c1.y, c2.y, c3.y),
            Vec4::new(c0.z, c1.z, c2.z, c3.z),
            Vec4::new(c0.w, c1.w, c2.w, c3.w),
        )
    }

    #[inline]
    pub fn upper_left_3x3(self) -> Mat3 {
        Mat3::from_cols(self.cols[0].xyz(), self.cols[1].xyz(), self.cols[2].xyz())
    }

    /// Matrix inverse via f64 Gauss-Jordan elimination; singular or non-finite input returns an error.
    pub fn inverse(self) -> Result<Self, MathError> {
        if !self.is_finite() {
            return Err(MathError::NonFinite);
        }
        let mut rows = [[0.0f64; 8]; 4];
        let mut scale = 0.0f64;
        for row in 0..4 {
            for col in 0..4 {
                let value = component(self.cols[col], row) as f64;
                rows[row][col] = value;
                scale = scale.max(value.abs());
            }
            rows[row][row + 4] = 1.0;
        }
        if scale == 0.0 {
            return Err(MathError::Singular);
        }
        let tolerance = scale * 1e-12;
        for col in 0..4 {
            let mut pivot_row = col;
            let mut pivot_abs = rows[col][col].abs();
            for (row, values) in rows.iter().enumerate().skip(col + 1) {
                let candidate = values[col].abs();
                if candidate > pivot_abs {
                    pivot_abs = candidate;
                    pivot_row = row;
                }
            }
            if pivot_abs <= tolerance {
                return Err(MathError::Singular);
            }
            if pivot_row != col {
                rows.swap(col, pivot_row);
            }
            let pivot = rows[col][col];
            for value in &mut rows[col] {
                *value /= pivot;
            }
            for row in 0..4 {
                if row == col {
                    continue;
                }
                let factor = rows[row][col];
                if factor != 0.0 {
                    for k in 0..8 {
                        rows[row][k] -= factor * rows[col][k];
                    }
                }
            }
        }
        let mut cols = [Vec4::ZERO; 4];
        for (col_index, col) in cols.iter_mut().enumerate() {
            *col = Vec4::new(
                rows[0][col_index + 4] as f32,
                rows[1][col_index + 4] as f32,
                rows[2][col_index + 4] as f32,
                rows[3][col_index + 4] as f32,
            );
        }
        Ok(Self { cols })
    }

    /// Normal matrix: inverse transpose of the upper-left 3x3, with identity translation and last row.
    pub fn normal_matrix(self) -> Result<Self, MathError> {
        let inv = self.upper_left_3x3().inverse()?.transpose();
        Ok(Self::from_cols(
            Vec4::from_vec3(inv.cols[0], 0.0),
            Vec4::from_vec3(inv.cols[1], 0.0),
            Vec4::from_vec3(inv.cols[2], 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ))
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.cols.iter().all(|c| c.is_finite())
    }
}

impl Mul for Mat3 {
    type Output = Self;

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::from_cols(
            self.mul_vec3(rhs.cols[0]),
            self.mul_vec3(rhs.cols[1]),
            self.mul_vec3(rhs.cols[2]),
        )
    }
}

impl Mul for Mat4 {
    type Output = Self;

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::from_cols(
            self.mul_vec4(rhs.cols[0]),
            self.mul_vec4(rhs.cols[1]),
            self.mul_vec4(rhs.cols[2]),
            self.mul_vec4(rhs.cols[3]),
        )
    }
}

impl Mul<Vec4> for Mat4 {
    type Output = Vec4;

    #[inline]
    fn mul(self, rhs: Vec4) -> Vec4 {
        self.mul_vec4(rhs)
    }
}

#[inline]
fn component(v: Vec4, index: usize) -> f32 {
    match index {
        0 => v.x,
        1 => v.y,
        2 => v.z,
        _ => v.w,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} != {b}");
    }

    #[test]
    fn mat4_inverse_identity_and_general() {
        let inv = Mat4::IDENTITY.inverse().unwrap();
        assert_eq!(inv, Mat4::IDENTITY);

        let m = Mat4::from_trs(
            Vec3::new(4.0, -2.0, 7.0),
            Quat::from_euler_xyz(Vec3::new(0.3, -0.4, 0.9)),
            Vec3::new(2.0, 0.5, 3.0),
        )
        .unwrap();
        let inv = m.inverse().unwrap();
        let p = m * inv;
        for (c, ident_c) in p.cols.iter().zip(Mat4::IDENTITY.cols.iter()) {
            assert_near(c.x, ident_c.x);
            assert_near(c.y, ident_c.y);
            assert_near(c.z, ident_c.z);
            assert_near(c.w, ident_c.w);
        }
        assert_eq!(
            Mat4::from_cols(Vec4::ZERO, Vec4::ZERO, Vec4::ZERO, Vec4::ZERO).inverse(),
            Err(MathError::Singular)
        );
    }

    #[test]
    fn mat3_inverse_roundtrip() {
        let r = Quat::from_euler_xyz(Vec3::new(0.1, 0.2, 0.3))
            .to_mat3()
            .unwrap();
        let p = r * r.inverse().unwrap();
        let identity = Mat3::IDENTITY;
        for (column, expected) in p.cols.iter().zip(identity.cols.iter()) {
            assert_near(column.x, expected.x);
            assert_near(column.y, expected.y);
            assert_near(column.z, expected.z);
        }
    }

    #[test]
    fn normal_matrix_handles_non_uniform_scale() {
        let m = Mat4::from_trs(Vec3::ZERO, Quat::IDENTITY, Vec3::new(2.0, 1.0, 0.5)).unwrap();
        let n = m.normal_matrix().unwrap();
        let transformed = n.transform_direction(Vec3::new(1.0, 1.0, 1.0));
        assert_near(transformed.x, 0.5);
        assert_near(transformed.y, 1.0);
        assert_near(transformed.z, 2.0);
    }
}
