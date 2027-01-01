//! Point-light shadow face matrices and per-frame upload encoding.

use super::*;

/// One selected point light with its six face matrices.
#[derive(Debug, Clone, Copy)]
pub(super) struct PointShadowLight {
    pub(super) matrices: [resonate_math::Mat4; 6],
}

/// Selected point lights for the current frame.
#[derive(Debug, Default)]
pub(super) struct PointShadowFrame {
    pub(super) lights: Vec<PointShadowLight>,
    pub(super) bytes: Vec<u8>,
}

pub(super) const POINT_SHADOW_NEAR: f32 = 0.05;
pub(super) const POINT_SHADOW_DEPTH_BIAS: f32 = 0.0015;
pub(super) const POINT_SHADOW_FACE_DIRECTIONS: [resonate_math::Vec3; 6] = [
    resonate_math::Vec3::new(1.0, 0.0, 0.0),
    resonate_math::Vec3::new(-1.0, 0.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, -1.0, 0.0),
    resonate_math::Vec3::new(0.0, 0.0, 1.0),
    resonate_math::Vec3::new(0.0, 0.0, -1.0),
];
pub(super) const POINT_SHADOW_FACE_UPS: [resonate_math::Vec3; 6] = [
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 0.0, -1.0),
    resonate_math::Vec3::new(0.0, 0.0, 1.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
];

/// Select the point lights with the largest on-screen influence and build
/// their six shadow face matrices plus the forward-shader data block.
pub(super) fn build_point_shadow_frame(
    view: &crate::extract::RenderView,
    settings: PointShadowSettings,
) -> PointShadowFrame {
    let mut frame = PointShadowFrame {
        lights: Vec::new(),
        bytes: vec![0u8; FORWARD_POINT_SHADOW_DATA_BYTES as usize],
    };
    let settings = settings.normalized();
    if !settings.enabled {
        return frame;
    }
    // Buffer indices must match encode_point_lights: only the first
    // FORWARD_MAX_POINT_LIGHTS point lights are uploaded for the frame.
    let mut candidates: Vec<(usize, resonate_math::Vec3, f32, f32)> = Vec::new();
    let mut buffer_index = 0usize;
    for light in &view.lights {
        if let crate::extract::RenderLight::Point {
            position,
            radius,
            intensity,
            ..
        } = *light
        {
            if buffer_index >= FORWARD_MAX_POINT_LIGHTS {
                break;
            }
            let radius = radius.max(1.0e-4);
            let distance = (position - view.world_position).length();
            let influence = intensity.max(0.0) / (distance - radius).max(0.1);
            candidates.push((buffer_index, position, radius, influence));
            buffer_index += 1;
        }
    }
    candidates.sort_by(|left, right| {
        right
            .3
            .total_cmp(&left.3)
            .then_with(|| left.0.cmp(&right.0))
    });
    candidates.truncate(settings.max_lights as usize);
    for (slot, (_, position, radius, _)) in candidates.iter().enumerate() {
        let far = radius.max(POINT_SHADOW_NEAR + 0.1);
        let projection = resonate_math::perspective_rh_reverse_z(
            std::f32::consts::FRAC_PI_2,
            1.0,
            POINT_SHADOW_NEAR,
            Some(far),
        )
        .unwrap_or(resonate_math::Mat4::IDENTITY);
        let mut matrices = [resonate_math::Mat4::IDENTITY; 6];
        for face in 0..6 {
            let target = *position + POINT_SHADOW_FACE_DIRECTIONS[face];
            let view_matrix =
                resonate_math::look_at_rh_zup(*position, target, POINT_SHADOW_FACE_UPS[face])
                    .unwrap_or(resonate_math::Mat4::IDENTITY);
            matrices[face] = projection * view_matrix;
        }
        let base = slot * FORWARD_POINT_SHADOW_ENTRY_BYTES as usize;
        for (face, matrix) in matrices.iter().enumerate() {
            for (column, value) in matrix.cols.iter().enumerate() {
                let offset = base + (face * 4 + column) * 16;
                for (component, scalar) in
                    [value.x, value.y, value.z, value.w].into_iter().enumerate()
                {
                    frame.bytes[offset + component * 4..offset + component * 4 + 4]
                        .copy_from_slice(&scalar.to_le_bytes());
                }
            }
        }
        let params_offset = base + 384;
        // params = [face resolution, atlas tile rows, depth bias, enabled].
        for (index, value) in [
            settings.face_resolution as f32,
            (settings.max_lights * 2) as f32,
            POINT_SHADOW_DEPTH_BIAS,
            1.0,
        ]
        .into_iter()
        .enumerate()
        {
            frame.bytes[params_offset + index * 4..params_offset + index * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        let position_offset = base + 400;
        for (index, value) in [position.x, position.y, position.z, *radius]
            .into_iter()
            .enumerate()
        {
            frame.bytes[position_offset + index * 4..position_offset + index * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        frame.lights.push(PointShadowLight { matrices });
    }
    frame
}
