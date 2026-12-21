use resonate_rhi::{DeviceDesc, RhiError};
use resonate_rhi_vulkan::{create_instance, create_instance_with_validation, vulkan_instance};

#[test]
fn vulkan_validation_layer_and_debug_messenger_report() {
    let instance = match create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping Vulkan validation test: no Vulkan loader available");
            return;
        }
        Err(error) => panic!("unexpected Vulkan validation instance error: {error}"),
    };
    let vulkan = vulkan_instance(&instance).expect("Vulkan backend instance present");
    if !vulkan.validation_layer_available() {
        eprintln!(
            "skipping Vulkan validation assertions: VK_LAYER_KHRONOS_validation is not installed"
        );
        assert!(!vulkan.validation_enabled());
        assert!(vulkan.validation_report().is_none());
        return;
    }
    assert!(vulkan.validation_enabled());
    let report = vulkan
        .validation_report()
        .expect("debug utils messenger should be installed when validation is enabled");

    if let Some(adapter) = instance.adapters().first() {
        let device = instance
            .create_device(
                0,
                DeviceDesc {
                    enable_validation: true,
                },
            )
            .expect("create Vulkan device with validation enabled");
        let buffer = device
            .create_buffer(resonate_rhi::BufferDesc {
                size: 64,
                usage: resonate_rhi::BufferUsage::UNIFORM,
                memory: resonate_rhi::MemoryKind::Upload,
                initial_state: resonate_rhi::BufferState::new(
                    resonate_rhi::PipelineStage::NONE,
                    resonate_rhi::AccessFlags::NONE,
                ),
            })
            .expect("create buffer under validation");
        device.destroy_buffer(buffer).unwrap();
        let _ = adapter.name.as_str();
    }
    assert_eq!(
        report.error_count(),
        0,
        "unexpected validation errors: {:?}",
        report.last_message()
    );

    let plain = create_instance().expect("create plain Vulkan instance");
    let plain_vulkan = vulkan_instance(&plain).expect("Vulkan backend instance present");
    assert!(!plain_vulkan.validation_enabled());
    assert!(plain_vulkan.validation_report().is_none());
}
