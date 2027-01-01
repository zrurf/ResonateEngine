//! ECS system registration and shared RenderExtract output.

use std::sync::Arc;

use parking_lot::Mutex;
use resonate_ecs::{EcsError, Phase, SystemId, SystemSpec, World};
use resonate_schemas::RegistryError;
use thiserror::Error;

use super::components::{RenderExtractComponents, register_render_extract_components};
use super::packet::{
    ExtractHistory, RenderExtractRequest, RenderFramePacket, extract_from_context,
    extract_with_history,
};

/// Errors from setting up or running the RenderExtract system.
#[derive(Debug, Error)]
pub enum RenderExtractError {
    #[error("component registration failed: {0}")]
    Registry(#[from] RegistryError),
    #[error("ECS system registration failed: {0}")]
    Ecs(#[from] EcsError),
}

struct ExtractorShared {
    request: RenderExtractRequest,
    packet: RenderFramePacket,
    history: ExtractHistory,
}

/// Owns RenderExtract components, the scheduled ECS system, and the latest
/// published [`RenderFramePacket`].
#[derive(Clone)]
pub struct RenderExtractor {
    components: RenderExtractComponents,
    shared: Arc<Mutex<ExtractorShared>>,
}

impl std::fmt::Debug for RenderExtractor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderExtractor")
            .field("components", &self.components)
            .finish_non_exhaustive()
    }
}

impl RenderExtractor {
    /// Register the built-in RenderExtract components on `world`.
    pub fn new(world: &mut World) -> Result<Self, RenderExtractError> {
        let components = register_render_extract_components(world)?;
        Ok(Self {
            components,
            shared: Arc::new(Mutex::new(ExtractorShared {
                request: RenderExtractRequest::default(),
                packet: RenderFramePacket::default(),
                history: ExtractHistory::default(),
            })),
        })
    }

    pub fn components(&self) -> RenderExtractComponents {
        self.components
    }

    /// Register the `render.extract` system in `Phase::RenderExtract`.
    pub fn register_system(&self, world: &mut World) -> Result<SystemId, RenderExtractError> {
        let components = self.components;
        let shared = Arc::clone(&self.shared);
        let registry = world.schema_registry();
        let scene_types = registry
            .component(resonate_scene::transform_type_id())
            .is_some()
            && registry
                .component(resonate_scene::child_of_type_id())
                .is_some();
        let mut spec = SystemSpec::new("render.extract", Phase::RenderExtract)
            .reads(components.camera)
            .reads(components.mesh_instance)
            .reads(components.directional_light)
            .reads(components.point_light)
            .main_thread(true);
        if scene_types {
            spec = spec
                .reads(resonate_scene::transform_type_id())
                .reads(resonate_scene::child_of_type_id());
        }
        Ok(world.add_system(spec, move |context| {
            let mut guard = shared.lock();
            let mut request = guard.request;
            request.frame_number = context.frame_number();
            match extract_from_context(
                context,
                &components,
                &request,
                &mut guard.history,
                scene_types,
            ) {
                Ok(packet) => guard.packet = packet,
                Err(error) => panic!("RenderExtract query failed: {error}"),
            }
        })?)
    }

    /// Set frame/request metadata used by the next scheduled extraction.
    pub fn set_request(&self, request: RenderExtractRequest) {
        self.shared.lock().request = request;
    }

    pub fn request(&self) -> RenderExtractRequest {
        self.shared.lock().request
    }

    /// Clone the latest packet published by the scheduled system or direct extraction.
    pub fn packet(&self) -> RenderFramePacket {
        self.shared.lock().packet.clone()
    }

    /// Run extraction immediately against `world` and update the shared packet.
    pub fn extract_now(&self, world: &World) -> RenderFramePacket {
        let mut guard = self.shared.lock();
        let request = guard.request;
        let packet = extract_with_history(world, &self.components, &request, &mut guard.history);
        guard.packet = packet.clone();
        packet
    }
}
