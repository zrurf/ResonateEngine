//! Quaternions
//!
//! Stored as xyzw with scalar w, four f32 fields totaling 16 bytes, align 4. Euler input uses
//! Blender-compatible XYZ order: rotation matrix Rz·Ry·Rx.

use core::ops::Mul;

use crate::MathError;
use crate::matrix::{Mat3, Mat4};
use crate::vector::Vec3;

/// Unit quaternion, 16 bytes, align 4.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    #[inline]
    pub fn length_squared(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }

    /// Normalize to a unit quaternion; zero or non-finite input returns an error.
    #[inline]
    pub fn normalize(self) -> Result<Self, MathError> {
        if !self.is_finite() {
            return Err(MathError::NonFinite);
        }
        let len_sq = self.length_squared();
        if len_sq <= f32::MIN_POSITIVE * f32::MIN_POSITIVE {
            return Err(MathError::Degenerate);
        }
        let inv = 1.0 / len_sq.sqrt();
        Ok(Self::new(
            self.x * inv,
            self.y * inv,
            self.z * inv,
            self.w * inv,
        ))
    }

    #[inline]
    pub fn conjugate(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    /// Quaternion inverse; zero quaternion returns an error.
    #[inline]
    pub fn inverse(self) -> Result<Self, MathError> {
        if !self.is_finite() {
            return Err(MathError::NonFinite);
        }
        let len_sq = self.length_squared();
        if len_sq <= f32::MIN_POSITIVE * f32::MIN_POSITIVE {
            return Err(MathError::Degenerate);
        }
        let inv = 1.0 / len_sq;
        let c = self.conjugate();
        Ok(Self::new(c.x * inv, c.y * inv, c.z * inv, c.w * inv))
    }

    /// Rotate around an axis by `angle_rad`; a zero axis returns a degenerate error.
    pub fn from_axis_angle(axis: Vec3, angle_rad: f32) -> Result<Self, MathError> {
        if !axis.is_finite() || !angle_rad.is_finite() {
            return Err(MathError::NonFinite);
        }
        let axis = axis.normalize()?;
        let (sin, cos) = (angle_rad * 0.5).sin_cos();
        Ok(Self::new(axis.x * sin, axis.y * sin, axis.z * sin, cos))
    }

    /// Construct a quaternion from Euler angles in radians using Blender XYZ order: R = Rz·Ry·Rx.
    pub fn from_euler_xyz(euler: Vec3) -> Self {
        let (sin_x, cos_x) = (euler.x * 0.5).sin_cos();
        let (sin_y, cos_y) = (euler.y * 0.5).sin_cos();
        let (sin_z, cos_z) = (euler.z * 0.5).sin_cos();
        let qx = Self::new(sin_x, 0.0, 0.0, cos_x);
        let qy = Self::new(0.0, sin_y, 0.0, cos_y);
        let qz = Self::new(0.0, 0.0, sin_z, cos_z);
        qz * qy * qx
    }

    /// Construct a unit quaternion from a pure rotation matrix.
    pub fn from_rotation_matrix(m: Mat3) -> Result<Self, MathError> {
        let [c0, c1, c2] = m.cols;
        let (r00, r10, r20) = (c0.x, c0.y, c0.z);
        let (r01, r11, r21) = (c1.x, c1.y, c1.z);
        let (r02, r12, r22) = (c2.x, c2.y, c2.z);
        let trace = r00 + r11 + r22;
        let q = if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            Self::new((r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s, 0.25 * s)
        } else if r00 > r11 && r00 > r22 {
            let s = (1.0 + r00 - r11 - r22).sqrt() * 2.0;
            Self::new(0.25 * s, (r01 + r10) / s, (r02 + r20) / s, (r21 - r12) / s)
        } else if r11 > r22 {
            let s = (1.0 + r11 - r00 - r22).sqrt() * 2.0;
            Self::new((r01 + r10) / s, 0.25 * s, (r12 + r21) / s, (r02 - r20) / s)
        } else {
            let s = (1.0 + r22 - r00 - r11).sqrt() * 2.0;
            Self::new((r02 + r20) / s, (r12 + r21) / s, 0.25 * s, (r10 - r01) / s)
        };
        q.normalize()
    }

    /// Rotate a vector; the quaternion is normalized before use.
    pub fn rotate_vec3(self, v: Vec3) -> Result<Vec3, MathError> {
        if !v.is_finite() {
            return Err(MathError::NonFinite);
        }
        let q = self.normalize()?;
        let t = q.xyz().cross(v) * 2.0;
        Ok(v + q.w * t + q.xyz().cross(t))
    }

    #[inline]
    pub const fn xyz(self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }

    /// Convert to a column-major 4x4 rotation matrix.
    pub fn to_mat4(self) -> Result<Mat4, MathError> {
        Ok(self.to_mat3()?.to_mat4())
    }

    /// Convert to a column-major 3x3 rotation matrix.
    pub fn to_mat3(self) -> Result<Mat3, MathError> {
        let q = self.normalize()?;
        let (x, y, z, w) = (q.x, q.y, q.z, q.w);
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;
        Ok(Mat3::from_cols(
            Vec3::new(1.0 - 2.0 * (yy + zz), 2.0 * (xy + wz), 2.0 * (xz - wy)),
            Vec3::new(2.0 * (xy - wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz + wx)),
            Vec3::new(2.0 * (xz + wy), 2.0 * (yz - wx), 1.0 - 2.0 * (xx + yy)),
        ))
    }

    /// Spherical linear interpolation; inputs are normalized and non-finite `t` returns an error.
    pub fn slerp(a: Self, b: Self, t: f32) -> Result<Self, MathError> {
        if !t.is_finite() || !a.is_finite() || !b.is_finite() {
            return Err(MathError::NonFinite);
        }
        let a = a.normalize()?;
        let mut b = b.normalize()?;
        let mut dot = a.dot(b);
        if dot < 0.0 {
            b = Self::new(-b.x, -b.y, -b.z, -b.w);
            dot = -dot;
        }
        if dot > 0.9995 {
            let lerped = Self::new(
                a.x + t * (b.x - a.x),
                a.y + t * (b.y - a.y),
                a.z + t * (b.z - a.z),
                a.w + t * (b.w - a.w),
            );
            return lerped.normalize();
        }
        let theta = dot.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        let w_a = ((1.0 - t) * theta).sin() / sin_theta;
        let w_b = (t * theta).sin() / sin_theta;
        Ok(Self::new(
            a.x * w_a + b.x * w_b,
            a.y * w_a + b.y * w_b,
            a.z * w_a + b.z * w_b,
            a.w * w_a + b.w * w_b,
        ))
    }
}

impl Mul for Quat {
    type Output = Self;

    /// Hamilton product; applying to column vectors composes as `q1 * q2`, first `q2` then `q1`.
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "{a} != {b}");
    }

    #[test]
    fn axis_angle_rotates_around_z() {
        let q =
            Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), core::f32::consts::FRAC_PI_2).unwrap();
        let v = q.rotate_vec3(Vec3::new(1.0, 0.0, 0.0)).unwrap();
        assert_near(v.x, 0.0);
        assert_near(v.y, 1.0);
        assert_near(v.z, 0.0);
    }

    #[test]
    fn euler_xyz_matches_matrix_order() {
        let euler = Vec3::new(0.3, -0.4, 0.7);
        let q = Quat::from_euler_xyz(euler);
        let qx = Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), euler.x).unwrap();
        let qy = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), euler.y).unwrap();
        let qz = Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), euler.z).unwrap();
        let expected = qz * qy * qx;
        for (a, b) in [
            (q.x, expected.x),
            (q.y, expected.y),
            (q.z, expected.z),
            (q.w, expected.w),
        ] {
            assert_near(a, b);
        }
        let v = Vec3::new(1.0, 2.0, 3.0);
        let via_q = q.rotate_vec3(v).unwrap();
        let via_m = q.to_mat3().unwrap().mul_vec3(v);
        assert_near(via_q.x, via_m.x);
        assert_near(via_q.y, via_m.y);
        assert_near(via_q.z, via_m.z);
    }

    #[test]
    fn roundtrip_rotation_matrix() {
        let q = Quat::from_euler_xyz(Vec3::new(0.2, 0.5, -1.1))
            .normalize()
            .unwrap();
        let m = q.to_mat3().unwrap();
        let q2 = Quat::from_rotation_matrix(m).unwrap();
        let v = Vec3::new(0.3, -0.7, 1.4);
        let a = q.rotate_vec3(v).unwrap();
        let b = q2.rotate_vec3(v).unwrap();
        assert_near(a.x, b.x);
        assert_near(a.y, b.y);
        assert_near(a.z, b.z);
    }

    #[test]
    fn slerp_endpoints() {
        let a = Quat::IDENTITY;
        let b =
            Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), core::f32::consts::FRAC_PI_2).unwrap();
        let start = Quat::slerp(a, b, 0.0).unwrap();
        let end = Quat::slerp(a, b, 1.0).unwrap();
        assert_near(start.w, a.w);
        assert_near(end.y, b.y);
        assert_near(end.w, b.w);
    }
}
