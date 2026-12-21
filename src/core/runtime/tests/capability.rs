use resonate_runtime::{
    CapabilityDescriptor, CapabilityError, CapabilityRegistry, InitPhase, ModuleContributions,
    ModuleDescriptor, ModuleVersion, RuntimeBuilder,
};

#[test]
fn capabilities_publish_immutable_typed_snapshots_and_track_missing_queries() {
    let mut registry = CapabilityRegistry::new();
    registry
        .define(CapabilityDescriptor::new("platform.hdr").with_description("display supports HDR"))
        .unwrap();
    registry
        .define(CapabilityDescriptor::new("platform.memory_mb"))
        .unwrap();
    registry
        .define(CapabilityDescriptor::new("platform.gpu_name"))
        .unwrap();
    assert!(registry.contains_definition("platform.hdr"));
    assert_eq!(
        registry.definition("platform.hdr").unwrap().description,
        "display supports HDR"
    );
    assert_eq!(registry.definitions().len(), 3);

    let initial = registry.snapshot();
    assert_eq!(initial.generation(), 0);
    assert!(!initial.contains("platform.hdr"));
    assert_eq!(initial.query::<bool>("platform.hdr").unwrap(), None);
    assert_eq!(
        initial.query_or("platform.memory_mb", 2048i64).unwrap(),
        2048
    );
    assert!(initial.ids().is_empty());

    let snapshot1 = registry.publish("platform.hdr", true).unwrap();
    assert!(snapshot1.generation() == 1);
    assert!(*snapshot1.query::<bool>("platform.hdr").unwrap().unwrap());
    let snapshot2 = registry.publish("platform.memory_mb", 8192i64).unwrap();
    assert_eq!(snapshot2.generation(), 2);
    let snapshot3 = registry
        .publish("platform.gpu_name", "RTX 4060".to_string())
        .unwrap();
    assert_eq!(snapshot3.generation(), 3);
    assert_eq!(snapshot3.len(), 3);
    assert_eq!(
        snapshot3.ids(),
        vec![
            "platform.gpu_name".to_string(),
            "platform.hdr".to_string(),
            "platform.memory_mb".to_string()
        ]
    );
    // Older snapshots stay immutable after newer publications.
    assert_eq!(initial.generation(), 0);
    assert_eq!(initial.query::<bool>("platform.hdr").unwrap(), None);
    assert_eq!(snapshot1.len(), 1);
    assert_eq!(
        registry
            .snapshot()
            .query::<String>("platform.gpu_name")
            .unwrap()
            .unwrap()
            .as_str(),
        "RTX 4060"
    );

    let snapshot4 = registry.publish("platform.hdr", false).unwrap();
    assert!(snapshot4.generation() == 4);
    assert!(!*snapshot4.query::<bool>("platform.hdr").unwrap().unwrap());
    assert!(*snapshot3.query::<bool>("platform.hdr").unwrap().unwrap());
    assert!(matches!(
        registry.publish("platform.hdr", 1u32),
        Err(CapabilityError::TypeMismatch { .. })
    ));
    assert!(matches!(
        registry.query::<u32>("platform.hdr"),
        Err(CapabilityError::TypeMismatch { .. })
    ));
    assert!(matches!(
        registry.publish("platform.unknown", true),
        Err(CapabilityError::UnknownCapability(_))
    ));

    assert_eq!(registry.query::<bool>("platform.missing").unwrap(), None);
    assert!(!registry.query_or("platform.missing", false).unwrap());
    assert_eq!(registry.query_or("platform.absent", 5i64).unwrap(), 5);
    assert_eq!(
        registry.take_missing_queries(),
        vec![
            "platform.missing".to_string(),
            "platform.absent".to_string()
        ]
    );
    assert!(registry.take_missing_queries().is_empty());

    for invalid in ["", "plain", ".x", "x.", "a..b", "a b.c"] {
        assert!(matches!(
            registry.define(CapabilityDescriptor::new(invalid)),
            Err(CapabilityError::InvalidName(_))
        ));
    }
    assert!(matches!(
        registry.define(CapabilityDescriptor::new("platform.hdr")),
        Err(CapabilityError::DuplicateName(_))
    ));

    registry.freeze();
    assert!(registry.is_frozen());
    assert!(matches!(
        registry.define(CapabilityDescriptor::new("platform.new")),
        Err(CapabilityError::Frozen)
    ));
    let snapshot5 = registry.publish("platform.hdr", true).unwrap();
    assert_eq!(snapshot5.generation(), 5);
}

#[test]
fn runtime_freezes_capabilities_and_rolls_back_optional_module_publications() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("platform", ModuleVersion::new(1, 0, 0), InitPhase::Platform)
                .with_contributions(
                    ModuleContributions::new()
                        .capability("platform.hdr")
                        .capability("platform.touch"),
                ),
            |services| {
                services.capabilities_mut().define(
                    CapabilityDescriptor::new("platform.hdr")
                        .with_description("display supports HDR"),
                )?;
                services.capabilities().publish("platform.hdr", true)?;
                services
                    .capabilities_mut()
                    .define(CapabilityDescriptor::new("platform.touch"))?;
                services.capabilities().publish("platform.touch", false)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new(
                "optional",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional()
            .with_contributions(ModuleContributions::new().capability("optional.gpu")),
            |services| {
                services
                    .capabilities_mut()
                    .define(CapabilityDescriptor::new("optional.gpu"))?;
                services.capabilities().publish("optional.gpu", 42u32)?;
                Err(resonate_runtime::RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame),
            |services| {
                assert!(
                    *services
                        .capabilities()
                        .query::<bool>("platform.hdr")?
                        .unwrap()
                );
                Ok(())
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert!(runtime.services().is_frozen());
    assert!(runtime.capabilities().is_frozen());
    assert!(runtime.capabilities().contains_definition("platform.hdr"));
    assert!(!runtime.capabilities().contains_definition("optional.gpu"));
    assert_eq!(runtime.capabilities().snapshot().generation(), 2);
    assert!(
        runtime
            .capabilities()
            .query::<u32>("optional.gpu")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        runtime.capabilities().take_missing_queries(),
        vec!["optional.gpu".to_string()]
    );

    let before = runtime.capabilities().snapshot();
    let after = runtime
        .capabilities()
        .publish("platform.hdr", false)
        .unwrap();
    assert!(after.generation() == 3);
    assert!(!*after.query::<bool>("platform.hdr").unwrap().unwrap());
    assert!(*before.query::<bool>("platform.hdr").unwrap().unwrap());
    runtime.shutdown().unwrap();
}
