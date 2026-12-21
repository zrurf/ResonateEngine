use resonate_rhi::{DeviceDesc, PipelineCacheDesc, RhiError};

#[test]
fn vulkan_pipeline_cache_merge_round_trips_native_data() {
    let instance = match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping Vulkan pipeline cache test: no Vulkan loader available");
            return;
        }
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan pipeline cache test: no Vulkan physical devices");
        return;
    }
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let target = device
        .create_pipeline_cache(PipelineCacheDesc::new())
        .unwrap();
    let source = device
        .create_pipeline_cache(PipelineCacheDesc::new())
        .unwrap();
    device.merge_pipeline_caches(target, &[source]).unwrap();
    let merged = device.pipeline_cache_data(target).unwrap();
    assert!(device.pipeline_cache_data(source).is_ok());
    let seeded = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(merged))
        .unwrap();
    device.destroy_pipeline_cache(seeded).unwrap();
    device.destroy_pipeline_cache(source).unwrap();
    assert!(device.merge_pipeline_caches(target, &[source]).is_err());
    device.destroy_pipeline_cache(target).unwrap();
}
