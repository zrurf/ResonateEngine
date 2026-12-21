//! TRS transforms and matrix decomposition
//!
//! `Transform` represents translation, rotation, and scale in the order `M = T · R · S`.

use crate::MathError;
use crate::matrix::Mat4;
use crate::quaternion::Quat;
use crate::vector::Vec3;

/// Translation, rotation, and scale transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    #[inline]
    pub const fn new(translation: Vec3, rotation: Quat, scale: Vec3) -> Self {
        Self {
            translation,
            rotation,
            scale,
        }
    }

    /// Compose into a column-major matrix `T · R · S`.
    pub fn to_matrix(&self) -> Result<Mat4, MathError> {
        Mat4::from_trs(self.translation, self.rotation, self.scale)
    }

    /// Decompose TRS from an affine matrix; returns an error for shear, perspective terms, or degenerate scale.
    pub fn from_matrix(m: &Mat4) -> Result<Self, MathError> {
        if !m.is_finite() {
            return Err(MathError::NonFinite);
        }
        let cols = m.cols;
        let affine_eps = 1e-4;
        let is_affine_row = cols[0].w.abs() <= affine_eps
            && cols[1].w.abs() <= affine_eps
            && cols[2].w.abs() <= affine_eps
            && (cols[3].w - 1.0).abs() <= affine_eps;
        if !is_affine_row {
            return Err(MathError::NotRepresentable("non-affine matrix"));
        }
        let translation = cols[3].xyz();
        let a0 = cols[0].xyz();
        let a1 = cols[1].xyz();
        let a2 = cols[2].xyz();
        let mut sx = a0.length();
        let sy = a1.length();
        let sz = a2.length();
        if sx <= 1e-8 || sy <= 1e-8 || sz <= 1e-8 {
            return Err(MathError::Degenerate);
        }
        let mut b0 = a0 / sx;
        let b1 = a1 / sy;
        let b2 = a2 / sz;
        if b0.dot(b1.cross(b2)) < 0.0 {
            sx = -sx;
            b0 = -b0;
        }
        let ortho_eps = 1e-3;
        let orthogonal = b0.dot(b1).abs() <= ortho_eps
            && b0.dot(b2).abs() <= ortho_eps
            && b1.dot(b2).abs() <= ortho_eps;
        if !orthogonal {
            return Err(MathError::NotRepresentable("shear or skewed transform"));
        }
        let rotation = Quat::from_rotation_matrix(crate::matrix::Mat3::from_cols(b0, b1, b2))?;
        Ok(Self {
            translation,
            rotation,
            scale: Vec3::new(sx, sy, sz),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} != {b}");
    }

    #[test]
    fn trs_roundtrip() {
        let t = Transform::new(
            Vec3::new(1.5, -4.0, 2.25),
            Quat::from_euler_xyz(Vec3::new(0.4, -0.2, 0.8)),
            Vec3::new(2.0, 0.75, 1.25),
        );
        let m = t.to_matrix().unwrap();
        let back = Transform::from_matrix(&m).unwrap();
        assert_near(back.translation.x, t.translation.x);
        assert_near(back.translation.y, t.translation.y);
        assert_near(back.translation.z, t.translation.z);
        assert_near(back.scale.x, t.scale.x);
        assert_near(back.scale.y, t.scale.y);
        assert_near(back.scale.z, t.scale.z);
        let v = Vec3::new(0.2, 0.5, -0.1);
        let a = t.rotation.rotate_vec3(v).unwrap();
        let b = back.rotation.rotate_vec3(v).unwrap();
        assert_near(a.x, b.x);
        assert_near(a.y, b.y);
        assert_near(a.z, b.z);
    }

    #[test]
    fn rejects_shear() {
        let mut m = Mat4::IDENTITY;
        m.cols[0].y = 0.5;
        assert_eq!(
            Transform::from_matrix(&m),
            Err(MathError::NotRepresentable("shear or skewed transform"))
        );
    }
}
