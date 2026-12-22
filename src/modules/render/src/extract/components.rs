//! Fixed-layout ECS components read by RenderExtract.

use resonate_ecs::World;
use resonate_math::{Mat4, Vec3, Vec4};
use resonate_schemas::{ComponentType, RegistryError, TypeLayout, stable_type_id};

/// Bit flag disabling a camera view.
pub const CAMERA_FLAG_DISABLED: u32 = 1 << 0;
/// Bit flag marking a mesh instance visible to extraction.
pub const MESH_INSTANCE_VISIBLE: u32 = 1 << 0;
/// Bit flag marking a mesh instance as a shadow caster.
pub const MESH_INSTANCE_CAST_SHADOW: u32 = 1 << 1;
/// Bit flag marking a mesh instance as dynamic (not static-batched).
pub const MESH_INSTANCE_DYNAMIC: u32 = 1 << 2;

pub fn camera_type_id() -> u64 {
    stable_type_id("render.Camera")
}

pub fn mesh_instance_type_id() -> u64 {
    stable_type_id("render.MeshInstance")
}

pub fn directional_light_type_id() -> u64 {
    stable_type_id("render.DirectionalLight")
}

pub fn point_light_type_id() -> u64 {
    stable_type_id("render.PointLight")
}

const CAMERA_SIZE: u32 = 104;
const MESH_INSTANCE_SIZE: u32 = 104;
const LIGHT_SIZE: u32 = 32;

/// Camera/view component: column-major view-projection matrix, world-space
/// position, clear color, layer mask, and flags.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraComponent {
    pub view_proj: Mat4,
    pub world_position: Vec3,
    pub clear_color: [f32; 4],
    pub layer_mask: u32,
    pub flags: u32,
}

impl CameraComponent {
    pub fn new(view_proj: Mat4, world_position: Vec3, clear_color: [f32; 4]) -> Self {
        Self {
            view_proj,
            world_position,
            clear_color,
            layer_mask: u32::MAX,
            flags: 0,
        }
    }

    pub fn with_layer_mask(mut self, layer_mask: u32) -> Self {
        self.layer_mask = layer_mask;
        self
    }

    pub fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    pub fn encode(&self) -> [u8; CAMERA_SIZE as usize] {
        let mut bytes = [0u8; CAMERA_SIZE as usize];
        write_mat4(&mut bytes[0..64], self.view_proj);
        write_vec4(&mut bytes[64..80], self.world_position, 0.0);
        write_f32x4(&mut bytes[80..96], self.clear_color);
        bytes[96..100].copy_from_slice(&self.layer_mask.to_le_bytes());
        bytes[100..104].copy_from_slice(&self.flags.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < CAMERA_SIZE as usize {
            return None;
        }
        Some(Self {
            view_proj: read_mat4(&bytes[0..64])?,
            world_position: read_vec4(&bytes[64..80])?.0,
            clear_color: read_f32x4(&bytes[80..96])?,
            layer_mask: read_u32(&bytes[96..100])?,
            flags: read_u32(&bytes[100..104])?,
        })
    }
}

/// Renderable mesh instance: world transform, mesh/material asset IDs,
/// optional world-space bounding sphere, layer mask, and flags.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshInstanceComponent {
    pub model: Mat4,
    pub mesh_asset_id: u64,
    pub material_asset_id: u64,
    pub bounds_center: Vec3,
    pub bounds_radius: f32,
    pub layer_mask: u32,
    pub flags: u32,
}

impl MeshInstanceComponent {
    pub fn new(model: Mat4, mesh_asset_id: u64, material_asset_id: u64) -> Self {
        Self {
            model,
            mesh_asset_id,
            material_asset_id,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            layer_mask: u32::MAX,
            flags: MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW,
        }
    }

    pub fn with_bounds(mut self, center: Vec3, radius: f32) -> Self {
        self.bounds_center = center;
        self.bounds_radius = radius.max(0.0);
        self
    }

    pub fn with_layer_mask(mut self, layer_mask: u32) -> Self {
        self.layer_mask = layer_mask;
        self
    }

    pub fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    pub fn is_visible(&self) -> bool {
        self.flags & MESH_INSTANCE_VISIBLE != 0
    }

    pub fn encode(&self) -> [u8; MESH_INSTANCE_SIZE as usize] {
        let mut bytes = [0u8; MESH_INSTANCE_SIZE as usize];
        write_mat4(&mut bytes[0..64], self.model);
        bytes[64..72].copy_from_slice(&self.mesh_asset_id.to_le_bytes());
        bytes[72..80].copy_from_slice(&self.material_asset_id.to_le_bytes());
        write_vec4(&mut bytes[80..96], self.bounds_center, self.bounds_radius);
        bytes[96..100].copy_from_slice(&self.layer_mask.to_le_bytes());
        bytes[100..104].copy_from_slice(&self.flags.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < MESH_INSTANCE_SIZE as usize {
            return None;
        }
        let (bounds_center, bounds_radius) = read_vec4(&bytes[80..96])?;
        Some(Self {
            model: read_mat4(&bytes[0..64])?,
            mesh_asset_id: read_u64(&bytes[64..72])?,
            material_asset_id: read_u64(&bytes[72..80])?,
            bounds_center,
            bounds_radius,
            layer_mask: read_u32(&bytes[96..100])?,
            flags: read_u32(&bytes[100..104])?,
        })
    }
}

/// Directional light component: world-space direction toward the light and
/// linear RGB color scaled by intensity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLightComponent {
    pub direction: Vec3,
    pub color: Vec3,
    pub intensity: f32,
}

impl DirectionalLightComponent {
    pub fn new(direction: Vec3, color: Vec3, intensity: f32) -> Self {
        Self {
            direction,
            color,
            intensity,
        }
    }

    pub fn encode(&self) -> [u8; LIGHT_SIZE as usize] {
        let mut bytes = [0u8; LIGHT_SIZE as usize];
        write_vec4(&mut bytes[0..16], self.direction, 0.0);
        write_vec4(&mut bytes[16..32], self.color, self.intensity);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < LIGHT_SIZE as usize {
            return None;
        }
        let (direction, _) = read_vec4(&bytes[0..16])?;
        let (color, intensity) = read_vec4(&bytes[16..32])?;
        Some(Self {
            direction,
            color,
            intensity,
        })
    }
}

/// Point light component: world-space position, influence radius, and linear
/// RGB color scaled by intensity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLightComponent {
    pub position: Vec3,
    pub radius: f32,
    pub color: Vec3,
    pub intensity: f32,
}

impl PointLightComponent {
    pub fn new(position: Vec3, radius: f32, color: Vec3, intensity: f32) -> Self {
        Self {
            position,
            radius,
            color,
            intensity,
        }
    }

    pub fn encode(&self) -> [u8; LIGHT_SIZE as usize] {
        let mut bytes = [0u8; LIGHT_SIZE as usize];
        write_vec4(&mut bytes[0..16], self.position, self.radius);
        write_vec4(&mut bytes[16..32], self.color, self.intensity);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < LIGHT_SIZE as usize {
            return None;
        }
        let (position, radius) = read_vec4(&bytes[0..16])?;
        let (color, intensity) = read_vec4(&bytes[16..32])?;
        Some(Self {
            position,
            radius,
            color,
            intensity,
        })
    }
}

/// Type IDs of the built-in RenderExtract components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderExtractComponents {
    pub camera: u64,
    pub mesh_instance: u64,
    pub directional_light: u64,
    pub point_light: u64,
}

fn component_type(name: &str, size: u32, align: u32) -> ComponentType {
    let qualified_name = format!("render.{name}");
    ComponentType {
        type_id: stable_type_id(&qualified_name),
        qualified_name,
        module: "render".to_string(),
        name: name.to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size, align },
        layout_hash: format!("builtin:render.{name}:v1:{size}:{align}"),
        migrations: Vec::new(),
    }
}

/// Register the built-in RenderExtract components on an ECS world.
pub fn register_render_extract_components(
    world: &mut World,
) -> Result<RenderExtractComponents, RegistryError> {
    world.register_component(component_type("Camera", CAMERA_SIZE, 4))?;
    world.register_component(component_type("MeshInstance", MESH_INSTANCE_SIZE, 8))?;
    world.register_component(component_type("DirectionalLight", LIGHT_SIZE, 4))?;
    world.register_component(component_type("PointLight", LIGHT_SIZE, 4))?;
    Ok(RenderExtractComponents {
        camera: camera_type_id(),
        mesh_instance: mesh_instance_type_id(),
        directional_light: directional_light_type_id(),
        point_light: point_light_type_id(),
    })
}

fn write_f32x4(dst: &mut [u8], values: [f32; 4]) {
    for (index, value) in values.iter().enumerate() {
        dst[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
}

fn write_vec4(dst: &mut [u8], value: Vec3, w: f32) {
    write_f32x4(dst, [value.x, value.y, value.z, w]);
}

fn write_mat4(dst: &mut [u8], value: Mat4) {
    for (column, vec) in value.cols.iter().enumerate() {
        let offset = column * 16;
        write_f32x4(&mut dst[offset..offset + 16], [vec.x, vec.y, vec.z, vec.w]);
    }
}

fn read_u32(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn read_u64(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))
}

fn read_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_f32x4(bytes: &[u8]) -> Option<[f32; 4]> {
    Some([
        read_f32(bytes, 0)?,
        read_f32(bytes, 4)?,
        read_f32(bytes, 8)?,
        read_f32(bytes, 12)?,
    ])
}

fn read_vec4(bytes: &[u8]) -> Option<(Vec3, f32)> {
    let values = read_f32x4(bytes)?;
    Some((Vec3::new(values[0], values[1], values[2]), values[3]))
}

fn read_mat4(bytes: &[u8]) -> Option<Mat4> {
    let values = read_f32x4(bytes)?;
    let cols = [
        Vec4::new(values[0], values[1], values[2], values[3]),
        {
            let values = read_f32x4(bytes.get(16..)?)?;
            Vec4::new(values[0], values[1], values[2], values[3])
        },
        {
            let values = read_f32x4(bytes.get(32..)?)?;
            Vec4::new(values[0], values[1], values[2], values[3])
        },
        {
            let values = read_f32x4(bytes.get(48..)?)?;
            Vec4::new(values[0], values[1], values[2], values[3])
        },
    ];
    let matrix = Mat4::from_cols(cols[0], cols[1], cols[2], cols[3]);
    matrix.is_finite().then_some(matrix)
}
