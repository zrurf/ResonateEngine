//! Frame-slot preparation, binding and vertex-layout helpers.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_frame_slots(
    frame_view: &mut FrameViewResources,
    pass_buffers: &mut ScenePassResources,
    prepared_pass_slot: &mut Option<(usize, ViewportExtent)>,
    device: &Device,
    slot_index: usize,
    view: &crate::extract::RenderView,
    viewport: ViewportExtent,
    grid: ClusterGrid,
    tint: [f32; 4],
    exposure: f32,
    shadow_enabled: bool,
    point_shadow_data: &[u8],
    plan: &SceneDrawPlan,
    jittered_view_proj: Option<resonate_math::Mat4>,
) -> Result<PreparedFrame, RhiError> {
    let frame_view_slot = frame_view.prepare_next(
        device,
        view,
        grid,
        viewport,
        tint,
        exposure,
        jittered_view_proj,
    )?;
    let pass_buffers_slot = match prepared_pass_slot.take() {
        Some((slot, prepared_viewport)) if prepared_viewport == viewport => slot,
        Some((_, prepared_viewport)) => {
            return Err(RhiError::InvalidArgument(format!(
                "compute scene pass viewport {}x{} does not match the render area {}x{}",
                prepared_viewport.width, prepared_viewport.height, viewport.width, viewport.height
            )));
        }
        None => pass_buffers.prepare_next(
            device,
            slot_index,
            view,
            viewport,
            grid,
            shadow_enabled,
            point_shadow_data,
            plan,
        )?,
    };
    Ok(PreparedFrame {
        frame_view_slot,
        pass_buffers_slot,
    })
}

pub(super) fn bind_frame_slots(
    frame_view: &FrameViewResources,
    pass_buffers: &ScenePassResources,
    encoder: &RenderPassEncoder<'_>,
    slots: PreparedFrame,
) -> Result<(), RhiError> {
    frame_view.bind_slot(encoder, slots.frame_view_slot)?;
    pass_buffers.bind_slot(encoder, slots.pass_buffers_slot)
}

pub(super) fn shadow_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        stride: RawVertex::BYTES as u32,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }
}

pub(super) fn raw_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        stride: RawVertex::BYTES as u32,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![
            VertexAttribute {
                location: 0,
                format: VertexFormat::Float32x3,
                offset: 0,
            },
            VertexAttribute {
                location: 1,
                format: VertexFormat::Float32x3,
                offset: 12,
            },
            VertexAttribute {
                location: 2,
                format: VertexFormat::Float32x2,
                offset: 24,
            },
            VertexAttribute {
                location: 3,
                format: VertexFormat::Float32x4,
                offset: 32,
            },
        ],
    }
}

pub(super) fn set_scene_viewport(
    encoder: &RenderPassEncoder<'_>,
    area: Rect2D,
) -> Result<(), RhiError> {
    encoder.set_viewport(Viewport {
        x: area.x as f32,
        y: area.y as f32,
        width: area.width as f32,
        height: area.height as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    })?;
    encoder.set_scissor(area)
}

pub(super) fn record_error(slot: &mut Option<RhiError>, result: Result<(), RhiError>) {
    if slot.is_none() {
        *slot = result.err();
    }
}
