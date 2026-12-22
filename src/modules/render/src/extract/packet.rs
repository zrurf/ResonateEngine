//! RenderExtract frame packet and CPU visibility pass.

use resonate_ecs::{EcsError, Entity, QueryFilter, SystemContext, World};
use resonate_math::{Mat4, Vec3, Vec4};

use super::components::{
    CAMERA_FLAG_DISABLED, CameraComponent, DirectionalLightComponent, MeshInstanceComponent,
    PointLightComponent, RenderExtractComponents,
};

/// Immutable per-frame input produced by RenderExtract.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenderFramePacket {
    pub frame_number: u64,
    pub time_seconds: f32,
    pub delta_seconds: f32,
    pub reset_history: bool,
    pub views: Vec<RenderView>,
    pub stats: RenderExtractStats,
}

impl RenderFramePacket {
    pub fn primary_view(&self) -> Option<&RenderView> {
        self.views.first()
    }
}

/// Request metadata supplied by the frame loop before RenderExtract runs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RenderExtractRequest {
    pub frame_number: u64,
    pub time_seconds: f32,
    pub delta_seconds: f32,
    pub reset_history: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderExtractStats {
    pub view_count: usize,
    pub item_count: usize,
    pub visible_item_count: usize,
    pub culled_item_count: usize,
    pub directional_light_count: usize,
    pub point_light_count: usize,
}

/// One camera/view packet entry with CPU-filtered render items and lights.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderView {
    pub view_id: u32,
    pub view_proj: Mat4,
    pub world_position: Vec3,
    pub clear_color: [f32; 4],
    pub layer_mask: u32,
    pub items: Vec<RenderItem>,
    pub lights: Vec<RenderLight>,
}

/// One visible mesh instance reference for rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderItem {
    pub entity: u64,
    pub mesh_asset_id: u64,
    pub material_asset_id: u64,
    pub transform: Mat4,
    pub bounds_center: Vec3,
    pub bounds_radius: f32,
    pub flags: u32,
}

/// Light entry consumed by the lighting path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RenderLight {
    Directional {
        direction: Vec3,
        color: Vec3,
        intensity: f32,
    },
    Point {
        position: Vec3,
        radius: f32,
        color: Vec3,
        intensity: f32,
    },
}

#[derive(Debug, Default)]
struct SceneSnapshot {
    cameras: Vec<CameraComponent>,
    meshes: Vec<(Entity, MeshInstanceComponent)>,
    directional_lights: Vec<DirectionalLightComponent>,
    point_lights: Vec<PointLightComponent>,
}

type ComponentVisitor<'a> = dyn FnMut(Entity, &[u8]) -> Result<(), EcsError> + 'a;

trait ComponentSource {
    fn for_each(&self, type_id: u64, visitor: &mut ComponentVisitor<'_>) -> Result<(), EcsError>;
}

impl ComponentSource for World {
    fn for_each(&self, type_id: u64, visitor: &mut ComponentVisitor<'_>) -> Result<(), EcsError> {
        let filter = QueryFilter::new().with(type_id);
        for row in self.query(&filter) {
            let bytes = row.read(type_id)?;
            visitor(row.entity(), bytes)?;
        }
        Ok(())
    }
}

struct ContextSource<'a>(&'a SystemContext);

impl ComponentSource for ContextSource<'_> {
    fn for_each(&self, type_id: u64, visitor: &mut ComponentVisitor<'_>) -> Result<(), EcsError> {
        let filter = QueryFilter::new().with(type_id);
        for row in self.0.query(filter)? {
            let bytes = row.read(type_id)?;
            visitor(row.entity(), bytes)?;
        }
        Ok(())
    }
}

fn collect_scene(
    source: &dyn ComponentSource,
    components: &RenderExtractComponents,
) -> Result<SceneSnapshot, EcsError> {
    let mut scene = SceneSnapshot::default();
    source.for_each(components.camera, &mut |_, bytes| {
        if let Some(camera) = CameraComponent::decode(bytes) {
            scene.cameras.push(camera);
        }
        Ok(())
    })?;
    source.for_each(components.mesh_instance, &mut |entity, bytes| {
        if let Some(mesh) = MeshInstanceComponent::decode(bytes) {
            scene.meshes.push((entity, mesh));
        }
        Ok(())
    })?;
    source.for_each(components.directional_light, &mut |_, bytes| {
        if let Some(light) = DirectionalLightComponent::decode(bytes) {
            scene.directional_lights.push(light);
        }
        Ok(())
    })?;
    source.for_each(components.point_light, &mut |_, bytes| {
        if let Some(light) = PointLightComponent::decode(bytes) {
            scene.point_lights.push(light);
        }
        Ok(())
    })?;
    Ok(scene)
}

fn build_packet(scene: SceneSnapshot, request: &RenderExtractRequest) -> RenderFramePacket {
    let mut views = Vec::new();
    let mut stats = RenderExtractStats {
        item_count: scene.meshes.len(),
        directional_light_count: scene.directional_lights.len(),
        point_light_count: scene.point_lights.len(),
        ..Default::default()
    };
    for (view_index, camera) in scene.cameras.iter().enumerate() {
        if camera.flags & CAMERA_FLAG_DISABLED != 0 {
            continue;
        }
        let frustum = Frustum::from_view_proj(camera.view_proj);
        let mut items = Vec::new();
        for (entity, mesh) in &scene.meshes {
            if !mesh.is_visible()
                || (mesh.layer_mask & camera.layer_mask) == 0
                || (mesh.bounds_radius > 0.0
                    && !frustum.intersects_sphere(mesh.bounds_center, mesh.bounds_radius))
            {
                stats.culled_item_count += 1;
                continue;
            }
            items.push(RenderItem {
                entity: entity.to_raw(),
                mesh_asset_id: mesh.mesh_asset_id,
                material_asset_id: mesh.material_asset_id,
                transform: mesh.model,
                bounds_center: mesh.bounds_center,
                bounds_radius: mesh.bounds_radius,
                flags: mesh.flags,
            });
            stats.visible_item_count += 1;
        }
        let mut lights =
            Vec::with_capacity(scene.directional_lights.len() + scene.point_lights.len());
        for light in &scene.directional_lights {
            lights.push(RenderLight::Directional {
                direction: light.direction,
                color: light.color,
                intensity: light.intensity,
            });
        }
        for light in &scene.point_lights {
            lights.push(RenderLight::Point {
                position: light.position,
                radius: light.radius,
                color: light.color,
                intensity: light.intensity,
            });
        }
        views.push(RenderView {
            view_id: view_index as u32,
            view_proj: camera.view_proj,
            world_position: camera.world_position,
            clear_color: camera.clear_color,
            layer_mask: camera.layer_mask,
            items,
            lights,
        });
    }
    stats.view_count = views.len();
    RenderFramePacket {
        frame_number: request.frame_number,
        time_seconds: request.time_seconds,
        delta_seconds: request.delta_seconds,
        reset_history: request.reset_history,
        views,
        stats,
    }
}

/// Run RenderExtract directly against an ECS world.
pub fn extract_frame(
    world: &World,
    components: &RenderExtractComponents,
    request: &RenderExtractRequest,
) -> RenderFramePacket {
    match collect_scene(world, components) {
        Ok(scene) => build_packet(scene, request),
        Err(_) => RenderFramePacket::default(),
    }
}

pub(crate) fn extract_from_context(
    context: &SystemContext,
    components: &RenderExtractComponents,
    request: &RenderExtractRequest,
) -> Result<RenderFramePacket, EcsError> {
    let scene = collect_scene(&ContextSource(context), components)?;
    Ok(build_packet(scene, request))
}

#[derive(Debug, Clone, Copy)]
struct Plane {
    normal: Vec3,
    distance: f32,
}

struct Frustum {
    planes: [Plane; 6],
}

impl Frustum {
    fn from_view_proj(matrix: Mat4) -> Self {
        let row = |index: usize| {
            Vec4::new(
                matrix.cols[0].component(index),
                matrix.cols[1].component(index),
                matrix.cols[2].component(index),
                matrix.cols[3].component(index),
            )
        };
        let row0 = row(0);
        let row1 = row(1);
        let row2 = row(2);
        let row3 = row(3);
        // Right-handed reverse-Z [0, 1] clip volume.
        let raw = [
            row3 + row0,
            row3 - row0,
            row3 + row1,
            row3 - row1,
            row2,
            row3 - row2,
        ];
        let mut planes = [Plane {
            normal: Vec3::ZERO,
            distance: 0.0,
        }; 6];
        for (index, value) in raw.into_iter().enumerate() {
            let normal = value.xyz();
            let length = normal.length();
            planes[index] = if length > 1.0e-12 {
                Plane {
                    normal: normal / length,
                    distance: value.w / length,
                }
            } else {
                Plane {
                    normal: Vec3::ZERO,
                    distance: f32::INFINITY,
                }
            };
        }
        Self { planes }
    }

    fn intersects_sphere(&self, center: Vec3, radius: f32) -> bool {
        for plane in &self.planes {
            if plane.normal.dot(center) + plane.distance < -radius {
                return false;
            }
        }
        true
    }
}

trait Vec4Component {
    fn component(self, index: usize) -> f32;
}

impl Vec4Component for Vec4 {
    fn component(self, index: usize) -> f32 {
        match index {
            0 => self.x,
            1 => self.y,
            2 => self.z,
            _ => self.w,
        }
    }
}
