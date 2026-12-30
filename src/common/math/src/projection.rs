//! Camera view and projection matrices
//!
//! Uses Z-up right-handed view space and reverse-Z `[0, 1]` clip depth (near = 1, far = 0).
//! Perspective supports an infinite far plane. Clip-space Y points down so view-space +Y maps to
//! negative NDC Y, matching the Vulkan viewport convention used by the renderer's screen-space UVs
//! (uv.y = 0 at clip.y = -1).

use crate::MathError;
use crate::matrix::Mat4;
use crate::vector::{Vec3, Vec4};

/// Build a Z-up right-handed view matrix; the camera looks along -Z and model forward is -Y.
pub fn look_at_rh_zup(eye: Vec3, target: Vec3, up: Vec3) -> Result<Mat4, MathError> {
    if !eye.is_finite() || !target.is_finite() || !up.is_finite() {
        return Err(MathError::NonFinite);
    }
    let forward = (target - eye).normalize()?;
    let right = forward.cross(up).normalize()?;
    let true_up = right.cross(forward);
    Ok(Mat4::from_cols(
        Vec4::new(right.x, true_up.x, -forward.x, 0.0),
        Vec4::new(right.y, true_up.y, -forward.y, 0.0),
        Vec4::new(right.z, true_up.z, -forward.z, 0.0),
        Vec4::new(-right.dot(eye), -true_up.dot(eye), forward.dot(eye), 1.0),
    ))
}

/// Build a right-handed reverse-Z perspective projection matrix.
///
/// `far = None` selects an infinite far plane, where depth is `near / distance`. The Y axis is
/// flipped so view-space +Y maps to negative NDC Y (Vulkan clip-space orientation).
pub fn perspective_rh_reverse_z(
    fov_y_radians: f32,
    aspect: f32,
    near: f32,
    far: Option<f32>,
) -> Result<Mat4, MathError> {
    if !fov_y_radians.is_finite() || !aspect.is_finite() || !near.is_finite() {
        return Err(MathError::NonFinite);
    }
    if fov_y_radians <= 0.0 || fov_y_radians >= core::f32::consts::PI {
        return Err(MathError::InvalidArgument("fov_y_radians out of (0, pi)"));
    }
    if aspect <= 0.0 {
        return Err(MathError::InvalidArgument("aspect must be positive"));
    }
    if near <= 0.0 {
        return Err(MathError::InvalidArgument("near must be positive"));
    }
    let (a, b) = match far {
        Some(far) => {
            if !far.is_finite() {
                return Err(MathError::NonFinite);
            }
            if far <= near {
                return Err(MathError::InvalidArgument("far must be greater than near"));
            }
            let denom = far - near;
            (near / denom, near * far / denom)
        }
        None => (0.0, near),
    };
    let f = 1.0 / (fov_y_radians * 0.5).tan();
    Ok(Mat4::from_cols(
        Vec4::new(f / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, -f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, a, -1.0),
        Vec4::new(0.0, 0.0, b, 0.0),
    ))
}

/// Build a right-handed reverse-Z orthographic projection matrix.
///
/// The Y axis is flipped to match [`perspective_rh_reverse_z`] and the Vulkan clip-space
/// orientation used by shadow atlases and screen-space sampling.
pub fn orthographic_rh_reverse_z(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    near: f32,
    far: f32,
) -> Result<Mat4, MathError> {
    if !left.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || !top.is_finite()
        || !near.is_finite()
        || !far.is_finite()
    {
        return Err(MathError::NonFinite);
    }
    if right <= left {
        return Err(MathError::InvalidArgument(
            "right must be greater than left",
        ));
    }
    if top <= bottom {
        return Err(MathError::InvalidArgument(
            "top must be greater than bottom",
        ));
    }
    if far <= near {
        return Err(MathError::InvalidArgument("far must be greater than near"));
    }
    let sx = 2.0 / (right - left);
    let sy = 2.0 / (top - bottom);
    let sz = 1.0 / (far - near);
    Ok(Mat4::from_cols(
        Vec4::new(sx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, -sy, 0.0, 0.0),
        Vec4::new(0.0, 0.0, sz, 0.0),
        Vec4::new(
            -(right + left) / (right - left),
            (top + bottom) / (top - bottom),
            far / (far - near),
            1.0,
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::Vec3;

    fn assert_near(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() <= eps, "{a} != {b} (eps {eps})");
    }

    #[test]
    fn look_at_z_up_convention() {
        let eye = Vec3::new(0.0, -10.0, 0.0);
        let view = look_at_rh_zup(eye, Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0)).unwrap();
        let origin = view.transform_point(Vec3::ZERO);
        assert_near(origin.x, 0.0, 1e-5);
        assert_near(origin.y, 0.0, 1e-5);
        assert_near(origin.z, -10.0, 1e-5);

        let right = view.transform_direction(Vec3::new(1.0, 0.0, 0.0));
        assert_near(right.x, 1.0, 1e-5);
        let up = view.transform_direction(Vec3::new(0.0, 0.0, 1.0));
        assert_near(up.y, 1.0, 1e-5);
    }

    #[test]
    fn perspective_infinite_far_reverse_z() {
        let proj = perspective_rh_reverse_z(1.0, 16.0 / 9.0, 0.1, None).unwrap();
        let depth_at = |d: f32| {
            let clip = proj * Vec4::new(0.0, 0.0, -d, 1.0);
            clip.z / clip.w
        };
        assert_near(depth_at(0.1), 1.0, 1e-5);
        assert_near(depth_at(10.0), 0.01, 1e-6);
        assert_near(depth_at(1.0e9), 1.0e-10, 1e-12);
        assert!(depth_at(100.0) < depth_at(10.0));
    }

    #[test]
    fn perspective_finite_far_reverse_z() {
        let proj = perspective_rh_reverse_z(1.0, 1.0, 0.5, Some(100.0)).unwrap();
        let depth_at = |d: f32| {
            let clip = proj * Vec4::new(0.0, 0.0, -d, 1.0);
            clip.z / clip.w
        };
        assert_near(depth_at(0.5), 1.0, 1e-5);
        assert_near(depth_at(100.0), 0.0, 1e-6);
        assert_near(
            depth_at(10.0),
            ((100.0 / 99.5) * (0.5 / 10.0)) - 0.5 / 99.5,
            1e-6,
        );
        assert_eq!(
            perspective_rh_reverse_z(0.0, 1.0, 0.1, None),
            Err(MathError::InvalidArgument("fov_y_radians out of (0, pi)"))
        );
    }

    #[test]
    fn orthographic_reverse_z() {
        let proj = orthographic_rh_reverse_z(-2.0, 2.0, -1.0, 1.0, 0.5, 10.5).unwrap();
        let depth_at = |d: f32| {
            let clip = proj * Vec4::new(0.0, 0.0, -d, 1.0);
            clip.z / clip.w
        };
        assert_near(depth_at(0.5), 1.0, 1e-5);
        assert_near(depth_at(10.5), 0.0, 1e-5);
        let corner = proj.transform_point(Vec3::new(2.0, 1.0, -0.5));
        assert_near(corner.x, 1.0, 1e-5);
        assert_near(corner.y, -1.0, 1e-5);
        assert_near(corner.z, 1.0, 1e-5);
    }

    #[test]
    fn perspective_y_maps_view_up_to_negative_ndc_y() {
        let proj = perspective_rh_reverse_z(1.0, 1.0, 0.1, None).unwrap();
        let above = proj * Vec4::new(0.0, 1.0, -1.0, 1.0);
        let below = proj * Vec4::new(0.0, -1.0, -1.0, 1.0);
        assert!(above.y / above.w < 0.0);
        assert!(below.y / below.w > 0.0);
        assert_near(above.y / above.w, -(below.y / below.w), 1e-6);
    }

    #[test]
    fn orthographic_y_maps_view_up_to_negative_ndc_y() {
        let proj = orthographic_rh_reverse_z(-2.0, 2.0, -1.0, 1.0, 0.5, 10.5).unwrap();
        let above = proj.transform_point(Vec3::new(0.0, 1.0, -0.5));
        let below = proj.transform_point(Vec3::new(0.0, -1.0, -0.5));
        assert_near(above.y, -1.0, 1e-5);
        assert_near(below.y, 1.0, 1e-5);
    }
}
