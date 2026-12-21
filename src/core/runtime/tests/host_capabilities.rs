use resonate_platform::HostInfo;
use resonate_runtime::{
    CapabilityError, CapabilityRegistry, HOST_CAPABILITY_IDS, InitPhase, ModuleContributions,
    ModuleDependency, ModuleDescriptor, ModuleVersion, RuntimeBuilder,
};

#[test]
fn runtime_installs_host_capabilities_as_one_snapshot() {
    let host = HostInfo::current();
    let mut host_contributions = ModuleContributions::new();
    for id in HOST_CAPABILITY_IDS {
        host_contributions = host_contributions.capability(id);
    }
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("platform", ModuleVersion::new(1, 0, 0), InitPhase::Platform)
                .with_contributions(host_contributions),
            move |services| {
                services.capabilities_mut().install_host_info(&host)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    let expected_host = host;
    builder
        .register_module(
            ModuleDescriptor::new("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::any("platform")),
            move |services| {
                let capabilities = services.capabilities();
                assert_eq!(
                    *capabilities
                        .query::<String>("platform.os")?
                        .expect("os capability"),
                    expected_host.os_name()
                );
                assert_eq!(
                    *capabilities
                        .query::<String>("platform.architecture")?
                        .expect("architecture capability"),
                    expected_host.architecture_name()
                );
                assert_eq!(
                    *capabilities
                        .query::<u32>("platform.pointer_width")?
                        .expect("pointer width capability"),
                    u32::from(expected_host.pointer_width_bits)
                );
                assert_eq!(
                    *capabilities
                        .query::<String>("platform.endianness")?
                        .expect("endianness capability"),
                    expected_host.endianness_name()
                );
                assert_eq!(
                    *capabilities
                        .query::<u32>("platform.logical_cpu_count")?
                        .expect("cpu count capability"),
                    expected_host.logical_cpu_count
                );
                assert_eq!(
                    *capabilities
                        .query::<u32>("platform.page_size")?
                        .expect("page size capability"),
                    expected_host.page_size_bytes
                );
                Ok(())
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    let snapshot = runtime.capabilities().snapshot();
    assert_eq!(snapshot.generation(), 1);
    if let Some(bytes) = host.physical_memory_bytes {
        assert_eq!(
            *snapshot
                .query::<u64>("platform.physical_memory")
                .unwrap()
                .expect("physical memory"),
            bytes
        );
    } else {
        assert!(
            snapshot
                .query::<u64>("platform.physical_memory")
                .unwrap()
                .is_none()
        );
    }
    let inspection = runtime.inspect();
    assert_eq!(inspection.capability_definitions.len(), 7);
    assert_eq!(inspection.capabilities.generation(), 1);
    runtime.shutdown().unwrap();
}

#[test]
fn host_capability_installation_rejects_duplicates_and_frozen_registries() {
    let host = HostInfo::current();
    let mut registry = CapabilityRegistry::new();
    registry.install_host_info(&host).unwrap();
    assert!(matches!(
        registry.install_host_info(&host),
        Err(CapabilityError::DuplicateName(id)) if id == "platform.os"
    ));
    assert_eq!(registry.definitions().len(), 7);
    assert_eq!(registry.snapshot().generation(), 1);

    let mut frozen = CapabilityRegistry::new();
    frozen.freeze();
    assert!(matches!(
        frozen.install_host_info(&host),
        Err(CapabilityError::Frozen)
    ));
    assert_eq!(frozen.definitions().len(), 0);
}
