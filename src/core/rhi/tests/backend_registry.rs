use std::any::Any;
use std::sync::{Arc, Mutex};

use resonate_rhi::{
    AccessFlags, AdapterInfo, BackendDevice, BackendInstance, BackendKind, BufferDesc,
    BufferHandle, BufferState, BufferUsage, DeviceCaps, DeviceDesc, DeviceType, Instance,
    InstanceDesc, MemoryKind, PipelineStage, QueueHandle, QueueKind, RhiError, TextureDesc,
    TextureHandle, TextureLayout, TextureState, register_backend,
};

static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Debug)]
struct FakeInstance {
    adapters: Vec<AdapterInfo>,
}

impl BackendInstance for FakeInstance {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn adapters(&self) -> &[AdapterInfo] {
        &self.adapters
    }

    fn create_device(
        &self,
        adapter_index: usize,
        _desc: DeviceDesc,
    ) -> Result<Arc<dyn BackendDevice>, RhiError> {
        if adapter_index >= self.adapters.len() {
            return Err(RhiError::AdapterNotFound {
                index: adapter_index,
                count: self.adapters.len(),
            });
        }
        Ok(Arc::new(FakeDevice))
    }
}

#[derive(Debug)]
struct FakeDevice;

impl BackendDevice for FakeDevice {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn backend_kind(&self) -> BackendKind {
        BackendKind::Metal
    }

    fn create_buffer(&self, handle: BufferHandle, desc: &BufferDesc) -> Result<(), RhiError> {
        if desc.size == 13 {
            return Err(RhiError::BackendInitFailed("rejected size 13".to_string()));
        }
        CALLS
            .lock()
            .unwrap()
            .push(format!("create_buffer:{handle:?}:{}", desc.size));
        Ok(())
    }

    fn destroy_buffer(&self, handle: BufferHandle) -> Result<(), RhiError> {
        CALLS
            .lock()
            .unwrap()
            .push(format!("destroy_buffer:{handle:?}"));
        Ok(())
    }

    fn create_queue(&self, handle: QueueHandle, kind: QueueKind) -> Result<(), RhiError> {
        CALLS
            .lock()
            .unwrap()
            .push(format!("create_queue:{handle:?}:{kind:?}"));
        Ok(())
    }

    fn destroy_queue(&self, handle: QueueHandle) -> Result<(), RhiError> {
        CALLS
            .lock()
            .unwrap()
            .push(format!("destroy_queue:{handle:?}"));
        Ok(())
    }

    fn create_texture(&self, _handle: TextureHandle, _desc: &TextureDesc) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "fake texture creation",
        })
    }
}

fn fake_factory(_desc: &InstanceDesc) -> Result<Arc<dyn BackendInstance>, RhiError> {
    Ok(Arc::new(FakeInstance {
        adapters: vec![AdapterInfo {
            backend: BackendKind::Metal,
            name: "Fake Metal Device".to_string(),
            device_type: DeviceType::DiscreteGpu,
            vendor_id: 1,
            device_id: 2,
            driver_version: 3,
            pipeline_cache_uuid: [0; 16],
            caps: DeviceCaps::null(),
        }],
    }))
}

#[test]
fn backend_registration_routes_instance_device_and_lifecycle_hooks() {
    CALLS.lock().unwrap().clear();
    assert!(matches!(
        register_backend(BackendKind::Null, fake_factory),
        Err(RhiError::InvalidArgument(_))
    ));
    register_backend(BackendKind::Metal, fake_factory).unwrap();
    register_backend(BackendKind::Metal, fake_factory).unwrap();

    let instance = Instance::new(InstanceDesc::new(BackendKind::Metal)).unwrap();
    assert_eq!(instance.backend(), BackendKind::Metal);
    assert_eq!(instance.adapters().len(), 1);
    assert_eq!(instance.adapters()[0].name, "Fake Metal Device");
    assert!(matches!(
        instance.create_device(1, DeviceDesc::default()),
        Err(RhiError::AdapterNotFound { index: 1, count: 1 })
    ));
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    assert_eq!(device.backend(), BackendKind::Metal);
    assert!(device.backend_device().is_some());
    assert_eq!(
        device.backend_device().unwrap().backend_kind(),
        BackendKind::Metal
    );

    let buffer = device
        .create_buffer(BufferDesc {
            size: 64,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    assert!(matches!(
        device.create_buffer(BufferDesc {
            size: 13,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        }),
        Err(RhiError::BackendInitFailed(_))
    ));
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    assert!(matches!(
        device.create_texture(TextureDesc {
            dimension: resonate_rhi::TextureDimension::D2,
            width: 8,
            height: 8,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: resonate_rhi::TextureFormat::Rgba8Unorm,
            usage: resonate_rhi::TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined
            ),
        }),
        Err(RhiError::UnsupportedFeature { .. })
    ));
    device.destroy_queue(queue).unwrap();
    device.destroy_buffer(buffer).unwrap();
    let calls = CALLS.lock().unwrap().clone();
    assert!(calls.iter().any(|call| call.starts_with("create_buffer:")));
    assert!(calls.iter().any(|call| call.starts_with("destroy_buffer:")));
    assert!(
        calls
            .iter()
            .any(|call| call == &format!("create_queue:{queue:?}:Graphics"))
    );
    assert!(
        calls
            .iter()
            .any(|call| call == &format!("destroy_queue:{queue:?}"))
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.starts_with("create_buffer:"))
            .count(),
        1
    );
}
