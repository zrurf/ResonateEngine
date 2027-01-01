//! RenderExtract frame packet and CPU visibility pass.

use std::collections::BTreeMap;

use resonate_ecs::{EcsError, Entity, QueryFilter, SystemContext, World};
use resonate_math::{Mat4, Transform, Vec3, Vec4};
use resonate_scene::{
    child_of_parent_from_bytes, child_of_type_id, local_transform_from_bytes, transform_type_id,
};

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
    /// Mesh instances kept for shadow rendering, including off-camera casters.
    pub shadow_caster_count: usize,
}

/// One camera/view packet entry with CPU-filtered render items and lights.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderView {
    pub view_id: u32,
    /// Current unjittered view-projection matrix.
    pub view_proj: Mat4,
    /// Previous frame's unjittered view-projection matrix, or `view_proj` on
    /// a history reset / first frame.
    pub previous_view_proj: Mat4,
    pub world_position: Vec3,
    pub clear_color: [f32; 4],
    pub layer_mask: u32,
    /// Subpixel jitter for this frame in framebuffer pixels, centered in
    /// `[-0.5, 0.5)` and applied only when a temporal AA consumer asks for it.
    pub jitter_pixels: [f32; 2],
    /// Subpixel jitter of the previous frame for temporal reprojection.
    pub previous_jitter_pixels: [f32; 2],
    /// Camera-visible items, already frustum culled and layer filtered.
    pub items: Vec<RenderItem>,
    /// Shadow-casting items for this view. This includes visible items with
    /// `MESH_INSTANCE_CAST_SHADOW` plus casters outside the camera frustum so
    /// their shadows still reach visible receivers.
    pub shadow_casters: Vec<RenderItem>,
    pub lights: Vec<RenderLight>,
}

impl RenderView {
    /// View-projection with this frame's subpixel jitter applied in clip space.
    pub fn jittered_view_proj(&self, width: u32, height: u32) -> Mat4 {
        apply_view_jitter(self.view_proj, self.jitter_pixels, width, height)
    }

    /// Previous frame's view-projection with its jitter applied in clip space.
    pub fn previous_jittered_view_proj(&self, width: u32, height: u32) -> Mat4 {
        apply_view_jitter(
            self.previous_view_proj,
            self.previous_jitter_pixels,
            width,
            height,
        )
    }
}

/// One visible mesh instance reference for rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderItem {
    pub entity: u64,
    pub mesh_asset_id: u64,
    pub material_asset_id: u64,
    pub transform: Mat4,
    /// Previous frame's transform for this entity; falls back to `transform`
    /// for new entities and history resets.
    pub previous_transform: Mat4,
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
    cameras: Vec<(Entity, CameraComponent)>,
    meshes: Vec<(Entity, MeshInstanceComponent)>,
    directional_lights: Vec<DirectionalLightComponent>,
    point_lights: Vec<PointLightComponent>,
    /// Local transforms from the `resonate-scene` `scene.Transform` component.
    transforms: BTreeMap<Entity, Transform>,
    /// Parent links from the `resonate-scene` `scene.ChildOf` relation component.
    parents: BTreeMap<Entity, Entity>,
}

impl SceneSnapshot {
    /// Resolve the scene hierarchy matrix for `entity`, or `None` when the
    /// entity has no `scene.Transform` component (the mesh component's model
    /// matrix is authoritative in that case).
    fn scene_matrix(&self, entity: Entity) -> Option<Mat4> {
        if !self.transforms.contains_key(&entity) {
            return None;
        }
        let mut chain = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut current = Some(entity);
        while let Some(node) = current {
            if !seen.insert(node) {
                break;
            }
            chain.push(node);
            current = self.parents.get(&node).copied();
        }
        let mut matrix = Mat4::IDENTITY;
        for node in chain.into_iter().rev() {
            let local = self
                .transforms
                .get(&node)
                .and_then(|transform| transform.to_matrix().ok())
                .unwrap_or(Mat4::IDENTITY);
            matrix = matrix * local;
        }
        Some(matrix)
    }
}

/// Cross-frame state kept by a stateful extractor for temporal contracts.
#[derive(Debug, Default)]
pub(crate) struct ExtractHistory {
    last_frame_number: Option<u64>,
    last_cameras: Vec<u64>,
    last_view_projs: Vec<Mat4>,
    last_jitters: Vec<[f32; 2]>,
    last_transforms: BTreeMap<u64, Mat4>,
    jitter_counter: u64,
}

type ComponentVisitor<'a> = dyn FnMut(Entity, &[u8]) -> Result<(), EcsError> + 'a;

trait ComponentSource {
    fn has_type(&self, type_id: u64) -> bool;

    fn for_each(
        &mut self,
        type_id: u64,
        visitor: &mut ComponentVisitor<'_>,
    ) -> Result<(), EcsError>;
}

impl ComponentSource for &World {
    fn has_type(&self, type_id: u64) -> bool {
        self.schema_registry().component(type_id).is_some()
    }

    fn for_each(
        &mut self,
        type_id: u64,
        visitor: &mut ComponentVisitor<'_>,
    ) -> Result<(), EcsError> {
        let filter = QueryFilter::new().with(type_id);
        for row in self.query(&filter) {
            let bytes = row.read(type_id)?;
            visitor(row.entity(), bytes)?;
        }
        Ok(())
    }
}

struct ContextSource<'a> {
    context: &'a mut SystemContext,
    scene_types: bool,
}

impl ComponentSource for ContextSource<'_> {
    fn has_type(&self, type_id: u64) -> bool {
        self.scene_types && (type_id == transform_type_id() || type_id == child_of_type_id())
    }

    fn for_each(
        &mut self,
        type_id: u64,
        visitor: &mut ComponentVisitor<'_>,
    ) -> Result<(), EcsError> {
        let filter = QueryFilter::new().with(type_id);
        for row in self.context.query(filter)? {
            let bytes = row.read(type_id)?;
            visitor(row.entity(), bytes)?;
        }
        Ok(())
    }
}

fn collect_scene(
    source: &mut dyn ComponentSource,
    components: &RenderExtractComponents,
) -> Result<SceneSnapshot, EcsError> {
    let mut scene = SceneSnapshot::default();
    source.for_each(components.camera, &mut |entity, bytes| {
        if let Some(camera) = CameraComponent::decode(bytes) {
            scene.cameras.push((entity, camera));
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
    if source.has_type(transform_type_id()) {
        source.for_each(transform_type_id(), &mut |entity, bytes| {
            if let Some(transform) = local_transform_from_bytes(bytes) {
                scene.transforms.insert(entity, transform);
            }
            Ok(())
        })?;
    }
    if source.has_type(child_of_type_id()) {
        source.for_each(child_of_type_id(), &mut |entity, bytes| {
            if let Some(parent) = child_of_parent_from_bytes(bytes) {
                scene.parents.insert(entity, parent);
            }
            Ok(())
        })?;
    }
    Ok(scene)
}

fn build_packet(
    scene: SceneSnapshot,
    request: &RenderExtractRequest,
    history: &mut ExtractHistory,
) -> RenderFramePacket {
    let mut views = Vec::new();
    let mut stats = RenderExtractStats {
        item_count: scene.meshes.len(),
        directional_light_count: scene.directional_lights.len(),
        point_light_count: scene.point_lights.len(),
        ..Default::default()
    };
    let active_cameras: Vec<(u64, CameraComponent)> = scene
        .cameras
        .iter()
        .filter(|(_, camera)| camera.flags & CAMERA_FLAG_DISABLED == 0)
        .map(|(entity, camera)| (entity.to_raw(), *camera))
        .collect();
    let camera_ids: Vec<u64> = active_cameras.iter().map(|(id, _)| *id).collect();
    let frame_continuous = history
        .last_frame_number
        .is_some_and(|previous| request.frame_number == previous.wrapping_add(1));
    let mut reset = request.reset_history
        || !frame_continuous
        || history.last_cameras != camera_ids
        || history.last_view_projs.len() != active_cameras.len()
        || history.last_jitters.len() != active_cameras.len();
    if reset {
        history.jitter_counter = 0;
    }
    let sample_index = history.jitter_counter.saturating_add(1);
    let jitter = halton_jitter(sample_index);
    // Entities carrying `scene.Transform` derive their world matrix from the
    // scene hierarchy; the mesh component matrix acts as a local model offset.
    let resolved_models: BTreeMap<Entity, Mat4> = scene
        .meshes
        .iter()
        .map(|(entity, mesh)| {
            let model = match scene.scene_matrix(*entity) {
                Some(scene_matrix) => scene_matrix * mesh.model,
                None => mesh.model,
            };
            (*entity, model)
        })
        .collect();
    for (view_index, (_, camera)) in active_cameras.iter().enumerate() {
        let frustum = Frustum::from_view_proj(camera.view_proj);
        let previous_view_proj = if reset {
            camera.view_proj
        } else {
            history
                .last_view_projs
                .get(view_index)
                .copied()
                .unwrap_or(camera.view_proj)
        };
        let previous_jitter = if reset {
            jitter
        } else {
            history
                .last_jitters
                .get(view_index)
                .copied()
                .unwrap_or(jitter)
        };
        let mut items = Vec::new();
        let mut shadow_casters = Vec::new();
        for (entity, mesh) in &scene.meshes {
            let visible = mesh.is_visible() && (mesh.layer_mask & camera.layer_mask) != 0;
            let in_frustum = mesh.bounds_radius <= 0.0
                || frustum.intersects_sphere(mesh.bounds_center, mesh.bounds_radius);
            let raw_entity = entity.to_raw();
            let model = resolved_models.get(entity).copied().unwrap_or(mesh.model);
            let previous_transform = if reset {
                model
            } else {
                history
                    .last_transforms
                    .get(&raw_entity)
                    .copied()
                    .unwrap_or(model)
            };
            let item = RenderItem {
                entity: raw_entity,
                mesh_asset_id: mesh.mesh_asset_id,
                material_asset_id: mesh.material_asset_id,
                transform: model,
                previous_transform,
                bounds_center: mesh.bounds_center,
                bounds_radius: mesh.bounds_radius,
                flags: mesh.flags,
            };
            if visible && in_frustum {
                items.push(item);
                stats.visible_item_count += 1;
            } else {
                stats.culled_item_count += 1;
            }
            if visible && mesh.flags & crate::extract::MESH_INSTANCE_CAST_SHADOW != 0 {
                shadow_casters.push(item);
            }
        }
        stats.shadow_caster_count += shadow_casters.len();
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
            previous_view_proj,
            world_position: camera.world_position,
            clear_color: camera.clear_color,
            layer_mask: camera.layer_mask,
            jitter_pixels: jitter,
            previous_jitter_pixels: previous_jitter,
            items,
            shadow_casters,
            lights,
        });
    }
    stats.view_count = views.len();
    if !views.is_empty() {
        // A reset is derived from the history contract; explicit requests are
        // always preserved so consumers see why history must be discarded.
        if request.reset_history {
            reset = true;
        }
        history.jitter_counter = sample_index;
    }
    history.last_frame_number = Some(request.frame_number);
    history.last_cameras = camera_ids;
    history.last_view_projs = views.iter().map(|view| view.view_proj).collect();
    history.last_jitters = views.iter().map(|view| view.jitter_pixels).collect();
    history.last_transforms = scene
        .meshes
        .iter()
        .map(|(entity, mesh)| {
            (
                entity.to_raw(),
                resolved_models.get(entity).copied().unwrap_or(mesh.model),
            )
        })
        .collect();
    RenderFramePacket {
        frame_number: request.frame_number,
        time_seconds: request.time_seconds,
        delta_seconds: request.delta_seconds,
        reset_history: reset,
        views,
        stats,
    }
}

/// First `index` (1-based) sample of the Van der Corput radical inverse in
/// `base`, in `[0, 1)`. Index zero returns zero.
pub fn halton(mut index: u64, base: u32) -> f32 {
    if base < 2 {
        return 0.0;
    }
    let base_u64 = u64::from(base);
    let mut result = 0.0f32;
    let mut fraction = 1.0f32;
    while index > 0 {
        fraction /= base as f32;
        result += fraction * (index % base_u64) as f32;
        index /= base_u64;
    }
    result
}

/// Centered Halton(2, 3) subpixel jitter in framebuffer pixels, in
/// `[-0.5, 0.5)`.
pub fn halton_jitter(index: u64) -> [f32; 2] {
    [halton(index, 2) - 0.5, halton(index, 3) - 0.5]
}

/// Apply a subpixel jitter given in framebuffer pixels to a clip-space
/// view-projection matrix. Positive x/y move the rendered image right/down.
pub fn apply_view_jitter(
    view_proj: Mat4,
    jitter_pixels: [f32; 2],
    width: u32,
    height: u32,
) -> Mat4 {
    if !jitter_pixels[0].is_finite() || !jitter_pixels[1].is_finite() || width == 0 || height == 0 {
        return view_proj;
    }
    let jx = jitter_pixels[0] * 2.0 / width as f32;
    let jy = jitter_pixels[1] * 2.0 / height as f32;
    let jittered = view_proj.cols.map(|column| {
        Vec4::new(
            column.x + jx * column.w,
            column.y + jy * column.w,
            column.z,
            column.w,
        )
    });
    Mat4::from_cols(jittered[0], jittered[1], jittered[2], jittered[3])
}

/// Project a world position into normalized frame-buffer UV coordinates
/// `[0, 1]` with `(0, 0)` at the top-left, matching the motion-vector shader.
pub fn projected_uv(view_proj: Mat4, world_position: Vec3) -> Option<[f32; 2]> {
    let clip = view_proj.mul_vec4(Vec4::from_vec3(world_position, 1.0));
    if clip.w <= 1.0e-6 || !clip.w.is_finite() {
        return None;
    }
    let uv = [clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5];
    if uv[0].is_finite() && uv[1].is_finite() {
        Some(uv)
    } else {
        None
    }
}

/// Framebuffer UV of a local-space point after the model and unjittered
/// view-projection transforms plus the subpixel jitter offset.
pub fn jittered_point_uv(
    view_proj: Mat4,
    jitter_pixels: [f32; 2],
    transform: Mat4,
    local_position: Vec3,
    width: u32,
    height: u32,
) -> Option<[f32; 2]> {
    let world = transform.transform_point(local_position);
    let uv = projected_uv(view_proj, world)?;
    let width = width.max(1) as f32;
    let height = height.max(1) as f32;
    Some([
        uv[0] + jitter_pixels[0] / width,
        uv[1] + jitter_pixels[1] / height,
    ])
}

/// CPU reference for the motion-vector prepass convention: previous frame UV
/// minus current frame UV, both including their respective subpixel jitters,
/// so adding the result to the current pixel UV lands on the previous frame's
/// sampling position.
#[allow(clippy::too_many_arguments)]
pub fn motion_vector_uv(
    current_view_proj: Mat4,
    previous_view_proj: Mat4,
    current_jitter_pixels: [f32; 2],
    previous_jitter_pixels: [f32; 2],
    current_transform: Mat4,
    previous_transform: Mat4,
    local_position: Vec3,
    width: u32,
    height: u32,
) -> [f32; 2] {
    let current = jittered_point_uv(
        current_view_proj,
        current_jitter_pixels,
        current_transform,
        local_position,
        width,
        height,
    );
    let previous = jittered_point_uv(
        previous_view_proj,
        previous_jitter_pixels,
        previous_transform,
        local_position,
        width,
        height,
    );
    match (previous, current) {
        (Some(previous), Some(current)) => {
            let motion = [previous[0] - current[0], previous[1] - current[1]];
            if motion[0].is_finite() && motion[1].is_finite() {
                motion
            } else {
                [0.0, 0.0]
            }
        }
        _ => [0.0, 0.0],
    }
}

/// Run RenderExtract directly against an ECS world without cross-frame state.
pub fn extract_frame(
    world: &World,
    components: &RenderExtractComponents,
    request: &RenderExtractRequest,
) -> RenderFramePacket {
    let mut source = world;
    let mut history = ExtractHistory::default();
    match collect_scene(&mut source, components) {
        Ok(scene) => build_packet(scene, request, &mut history),
        Err(_) => RenderFramePacket::default(),
    }
}

pub(crate) fn extract_from_context(
    context: &mut SystemContext,
    components: &RenderExtractComponents,
    request: &RenderExtractRequest,
    history: &mut ExtractHistory,
    scene_types: bool,
) -> Result<RenderFramePacket, EcsError> {
    let mut source = ContextSource {
        context,
        scene_types,
    };
    let scene = collect_scene(&mut source, components)?;
    Ok(build_packet(scene, request, history))
}

pub(crate) fn extract_with_history(
    world: &World,
    components: &RenderExtractComponents,
    request: &RenderExtractRequest,
    history: &mut ExtractHistory,
) -> RenderFramePacket {
    let mut source = world;
    match collect_scene(&mut source, components) {
        Ok(scene) => build_packet(scene, request, history),
        Err(_) => RenderFramePacket::default(),
    }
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
