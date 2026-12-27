//! Scene draw planning for the forward renderer.
//!
//! One plan turns the camera-visible items into material-grouped indirect draw
//! commands backed by the shared mesh slab, and filters the shadow caster list
//! per cascade with each cascade's light-space orthographic frustum. Commands
//! store the scene instance index in `firstInstance`, which the shaders read
//! through `SV_StartInstanceLocation`.

use resonate_math::{Mat4, Vec3, Vec4};

use crate::extract::{MESH_INSTANCE_CAST_SHADOW, RenderItem, RenderView};

use super::lighting::{
    CsmSettings, ShadowCascadeSet, build_shadow_cascades, collect_scene_instance_candidates,
};

/// Maximum number of directional shadow cascades supported by the shader and
/// shadow data layout.
pub(crate) const FORWARD_CSM_MAX_CASCADES: usize = 4;

/// Mesh slab offsets needed to encode one indirect draw command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshDrawInfo {
    pub index_count: u32,
    pub index_offset: u32,
    pub vertex_offset: u32,
}

/// One `DrawIndexedIndirectCommand` in shader-consumable form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct IndirectCommand {
    pub index_count: u32,
    pub instance_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
}

impl IndirectCommand {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        for value in [
            self.index_count,
            self.instance_count,
            self.first_index,
            self.base_vertex as u32,
            self.first_instance,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}

/// Contiguous command range in the per-frame indirect argument buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DrawRange {
    pub first_command: u32,
    pub command_count: u32,
}

impl DrawRange {
    pub(crate) fn byte_offset(self) -> u64 {
        self.first_command as u64 * super::lighting::FORWARD_INDIRECT_COMMAND_BYTES as u64
    }
}

/// One forward material batch: every item in the range shares the bound
/// material and therefore one batch draw call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrawBatch {
    /// Registered material asset ID, or `None` for the primary fallback
    /// material.
    pub material: Option<u64>,
    pub commands: DrawRange,
}

/// Per-cascade shadow command range plus caster/cull diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CascadeDrawPlan {
    pub commands: DrawRange,
    /// Casters kept by this cascade's orthographic frustum test.
    pub casters: u32,
    /// Casters rejected by this cascade's orthographic frustum test.
    pub culled: u32,
}

/// Complete per-frame draw plan shared by every geometry pass.
#[derive(Debug, Clone, Default)]
pub(crate) struct SceneDrawPlan {
    pub commands: Vec<IndirectCommand>,
    pub forward: DrawRange,
    pub batches: Vec<DrawBatch>,
    /// Unfrustum-culled caster commands for point-light shadow faces.
    pub shadow_all: DrawRange,
    pub cascades: [CascadeDrawPlan; FORWARD_CSM_MAX_CASCADES],
    pub cascade_count: usize,
    pub cascades_set: ShadowCascadeSet,
    pub scene_instances: Vec<RenderItem>,
    pub instances_demanded: usize,
    pub instances_uploaded: usize,
    pub instances_dropped: usize,
    pub shadow_caster_count: usize,
}

/// Build the per-frame forward and shadow draw plan.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_scene_draw_plan(
    view: &RenderView,
    capacity: usize,
    gpu_cull: bool,
    shadow_enabled: bool,
    point_shadows_enabled: bool,
    csm: CsmSettings,
    has_material: impl Fn(u64) -> bool,
    mesh_info: impl Fn(u64) -> Option<MeshDrawInfo>,
) -> SceneDrawPlan {
    let cascade_set = build_shadow_cascades(view, csm);
    let candidates = collect_scene_instance_candidates(view);
    let demanded = candidates.len();
    let uploaded = demanded.min(capacity);
    let scene_instances = candidates[..uploaded].to_vec();
    let dropped = demanded - uploaded;

    let mut plan = SceneDrawPlan {
        cascades_set: cascade_set,
        instances_demanded: demanded,
        instances_uploaded: uploaded,
        instances_dropped: dropped,
        scene_instances,
        ..Default::default()
    };

    let visible_limit = view.items.len().min(uploaded);
    let initial_instance_count = if gpu_cull { 0 } else { 1 };
    let mut grouped: Vec<(Option<u64>, usize, MeshDrawInfo)> = Vec::new();
    for (item_index, item) in view.items[..visible_limit].iter().enumerate() {
        let Some(info) = mesh_info(item.mesh_asset_id) else {
            continue;
        };
        if info.index_count == 0 {
            continue;
        }
        let material = has_material(item.material_asset_id).then_some(item.material_asset_id);
        grouped.push((material, item_index, info));
    }
    // Registered materials first in asset-id order, fallback primary last.
    grouped.sort_by_key(|(material, item_index, _)| (material.is_none(), *material, *item_index));
    let forward_start = plan.commands.len() as u32;
    let mut cursor = 0usize;
    while cursor < grouped.len() {
        let material = grouped[cursor].0;
        let group_start = plan.commands.len() as u32;
        let mut next = cursor;
        while next < grouped.len() && grouped[next].0 == material {
            let (_, item_index, info) = grouped[next];
            plan.commands.push(IndirectCommand {
                index_count: info.index_count,
                instance_count: initial_instance_count,
                first_index: info.index_offset,
                base_vertex: info.vertex_offset as i32,
                first_instance: item_index as u32,
            });
            next += 1;
        }
        plan.batches.push(DrawBatch {
            material,
            commands: DrawRange {
                first_command: group_start,
                command_count: (next - cursor) as u32,
            },
        });
        cursor = next;
    }
    plan.forward = DrawRange {
        first_command: forward_start,
        command_count: plan.commands.len() as u32 - forward_start,
    };

    let casters: Vec<(u32, RenderItem)> = plan
        .scene_instances
        .iter()
        .enumerate()
        .filter(|(_, item)| item.flags & MESH_INSTANCE_CAST_SHADOW != 0)
        .map(|(index, item)| (index as u32, *item))
        .collect();
    plan.shadow_caster_count = casters.len();

    if shadow_enabled || point_shadows_enabled {
        let start = plan.commands.len() as u32;
        for (scene_index, item) in &casters {
            if let Some(info) = mesh_info(item.mesh_asset_id)
                && info.index_count > 0
            {
                plan.commands.push(IndirectCommand {
                    index_count: info.index_count,
                    instance_count: 1,
                    first_index: info.index_offset,
                    base_vertex: info.vertex_offset as i32,
                    first_instance: *scene_index,
                });
            }
        }
        plan.shadow_all = DrawRange {
            first_command: start,
            command_count: plan.commands.len() as u32 - start,
        };
    }

    if shadow_enabled && cascade_set.enabled {
        let cascade_count = cascade_set.cascade_count.min(FORWARD_CSM_MAX_CASCADES);
        plan.cascade_count = cascade_count;
        for cascade in 0..cascade_count {
            let matrix = cascade_set.matrices[cascade];
            let mut kept = 0u32;
            let mut culled = 0u32;
            let start = plan.commands.len() as u32;
            for (scene_index, item) in &casters {
                if bounds_intersect_frustum(matrix, item.bounds_center, item.bounds_radius) {
                    kept += 1;
                    if let Some(info) = mesh_info(item.mesh_asset_id)
                        && info.index_count > 0
                    {
                        plan.commands.push(IndirectCommand {
                            index_count: info.index_count,
                            instance_count: 1,
                            first_index: info.index_offset,
                            base_vertex: info.vertex_offset as i32,
                            first_instance: *scene_index,
                        });
                    }
                } else {
                    culled += 1;
                }
            }
            plan.cascades[cascade] = CascadeDrawPlan {
                commands: DrawRange {
                    first_command: start,
                    command_count: plan.commands.len() as u32 - start,
                },
                casters: kept,
                culled,
            };
        }
    }

    plan
}

/// Encode all commands of `plan` into the contiguous indirect argument buffer.
pub(crate) fn encode_plan_commands(plan: &SceneDrawPlan, encoded: &mut Vec<u8>) {
    encoded.clear();
    encoded.reserve(plan.commands.len() * super::lighting::FORWARD_INDIRECT_COMMAND_BYTES);
    for command in &plan.commands {
        command.encode(encoded);
    }
}

/// Test whether a world-space bounding sphere intersects the reverse-Z
/// orthographic clip volume of `view_proj`.
pub(crate) fn bounds_intersect_frustum(view_proj: Mat4, center: Vec3, radius: f32) -> bool {
    if !center.is_finite() || !radius.is_finite() {
        return false;
    }
    if radius <= 0.0 {
        return true;
    }
    let row = |index: usize| -> Vec4 {
        let component = |value: Vec4| match index {
            0 => value.x,
            1 => value.y,
            2 => value.z,
            _ => value.w,
        };
        Vec4::new(
            component(view_proj.cols[0]),
            component(view_proj.cols[1]),
            component(view_proj.cols[2]),
            component(view_proj.cols[3]),
        )
    };
    let row0 = row(0);
    let row1 = row(1);
    let row2 = row(2);
    let row3 = row(3);
    let planes = [
        row3 + row0,
        row3 - row0,
        row3 + row1,
        row3 - row1,
        row2,
        row3 - row2,
    ];
    for coefficients in planes {
        let normal = Vec3::new(coefficients.x, coefficients.y, coefficients.z);
        let length = normal.length();
        if length <= 1.0e-12 || !length.is_finite() {
            continue;
        }
        let distance = coefficients.w / length;
        if normal.dot(center) / length + distance < -radius {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use resonate_math::{Mat4, Vec3};

    use super::*;
    use crate::extract::{
        MESH_INSTANCE_CAST_SHADOW, MESH_INSTANCE_VISIBLE, RenderItem, RenderLight, RenderView,
    };

    fn item(entity: u64, material: u64, mesh: u64, x: f32) -> RenderItem {
        RenderItem {
            entity,
            mesh_asset_id: mesh,
            material_asset_id: material,
            transform: Mat4::IDENTITY,
            bounds_center: Vec3::new(x, 0.0, 0.0),
            bounds_radius: 1.0,
            previous_transform: Mat4::IDENTITY,
            flags: MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW,
        }
    }

    fn view(items: Vec<RenderItem>) -> RenderView {
        RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            previous_view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
            shadow_casters: items.clone(),
            items,
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.4, 0.8, 0.6),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 1.0,
            }],
        }
    }

    fn info(index_count: u32) -> MeshDrawInfo {
        MeshDrawInfo {
            index_count,
            index_offset: 0,
            vertex_offset: 0,
        }
    }

    #[test]
    fn material_groups_form_one_batch_per_material_and_keep_scene_indices() {
        let items = vec![
            item(1, 2, 1, 0.0),
            item(2, 1, 1, 1.0),
            item(3, 2, 1, 2.0),
            item(4, 3, 1, 3.0),
        ];
        let plan = build_scene_draw_plan(
            &view(items),
            16,
            false,
            false,
            false,
            CsmSettings::default(),
            |id| id == 1 || id == 2,
            |_| Some(info(6)),
        );
        assert_eq!(plan.batches.len(), 3);
        assert_eq!(plan.forward.command_count, 4);
        // Registered material 1, registered material 2, then fallback primary.
        assert_eq!(plan.batches[0].material, Some(1));
        assert_eq!(plan.batches[1].material, Some(2));
        assert_eq!(plan.batches[2].material, None);
        let first_instances: Vec<u32> = plan
            .commands
            .iter()
            .map(|command| command.first_instance)
            .collect();
        assert_eq!(first_instances, vec![1, 0, 2, 3]);
        assert_eq!(plan.batches[0].commands.command_count, 1);
        assert_eq!(plan.batches[1].commands.command_count, 2);
        assert_eq!(plan.batches[2].commands.command_count, 1);
    }

    #[test]
    fn many_identical_material_items_collapse_into_one_batch() {
        let items: Vec<RenderItem> = (0..10_000)
            .map(|index| item(index as u64, 7, 1, index as f32 * 0.001))
            .collect();
        let plan = build_scene_draw_plan(
            &view(items),
            16_384,
            true,
            false,
            false,
            CsmSettings::default(),
            |id| id == 7,
            |_| Some(info(3)),
        );
        assert_eq!(plan.batches.len(), 1);
        assert_eq!(plan.forward.command_count, 10_000);
        assert_eq!(plan.batches[0].commands.command_count, 10_000);
        assert!(
            plan.commands
                .iter()
                .all(|command| command.instance_count == 0)
        );
        assert_eq!(plan.instances_uploaded, 10_000);
    }

    #[test]
    fn per_cascade_culling_filters_out_of_box_casters() {
        let mut items = vec![item(1, 1, 1, 0.0)];
        items.push(item(2, 1, 1, 100.0));
        let plan = build_scene_draw_plan(
            &view(items),
            16,
            false,
            true,
            false,
            CsmSettings::default(),
            |_| true,
            |_| Some(info(6)),
        );
        assert!(plan.cascades_set.enabled);
        assert_eq!(plan.cascade_count, 2);
        assert_eq!(plan.shadow_caster_count, 2);
        // The distant caster is outside both small default cascades.
        assert_eq!(plan.cascades[0].casters, 1);
        assert_eq!(plan.cascades[0].culled, 1);
        assert_eq!(plan.cascades[0].commands.command_count, 1);
        assert_eq!(plan.cascades[1].casters, 1);
        assert_eq!(plan.cascades[1].culled, 1);
    }

    /// Reproducible release benchmark for the 10k-instance submission path.
    /// Run with `cargo test --release -p resonate-render --lib benchmark_ten_thousand -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn benchmark_ten_thousand_identical_instances() {
        use std::time::Instant;
        let base_items: Vec<RenderItem> = (0..10_000u64)
            .map(|index| item(index, 7, 1, index as f32 * 0.001))
            .collect();
        let csm = CsmSettings::default();
        for (label, shadow_enabled, point_shadows) in
            [("forward_only", false, false), ("with_csm", true, true)]
        {
            let mut items = base_items.clone();
            if !shadow_enabled {
                for entry in &mut items {
                    entry.flags &= !MESH_INSTANCE_CAST_SHADOW;
                }
            }
            let view = view(items);
            let build = || {
                build_scene_draw_plan(
                    &view,
                    16_384,
                    true,
                    shadow_enabled,
                    point_shadows,
                    csm,
                    |id| id == 7,
                    |_| Some(info(3)),
                )
            };
            for _ in 0..3 {
                let _ = build();
            }
            let iterations = 50u32;
            let started = Instant::now();
            let mut last = None;
            for _ in 0..iterations {
                last = Some(build());
            }
            let elapsed = started.elapsed();
            let plan = last.unwrap();
            let per_plan_us = elapsed.as_secs_f64() * 1_000_000.0 / f64::from(iterations);
            println!(
                "batching cpu mode={label} instances={} forward_commands={} scene_batches={} forward_draw_calls=1 vs_per_item={} csm_casters={} plan_us={:.1}",
                plan.instances_uploaded,
                plan.forward.command_count,
                plan.batches.len(),
                plan.forward.command_count,
                plan.shadow_caster_count,
                per_plan_us
            );
        }
    }

    #[test]
    fn capacity_truncates_visible_and_caster_instances() {
        let items = vec![item(1, 1, 1, 0.0), item(2, 1, 1, 1.0), item(3, 1, 1, 2.0)];
        let plan = build_scene_draw_plan(
            &view(items),
            2,
            false,
            true,
            true,
            CsmSettings::default(),
            |_| true,
            |_| Some(info(6)),
        );
        assert_eq!(plan.instances_demanded, 3);
        assert_eq!(plan.instances_uploaded, 2);
        assert_eq!(plan.instances_dropped, 1);
        assert_eq!(plan.forward.command_count, 2);
        assert_eq!(plan.shadow_caster_count, 2);
        assert!(
            plan.commands
                .iter()
                .all(|command| command.first_instance < 2)
        );
    }
}
