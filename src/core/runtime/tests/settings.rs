use resonate_runtime::{
    InitPhase, ModuleContributions, ModuleDescriptor, ModuleVersion, RuntimeBuilder,
    SettingDescriptor, SettingError, SettingLayer, SettingScope, SettingValue, SettingValueSource,
    SettingsRegistry,
};

#[test]
fn settings_resolve_layers_with_source_tracing_and_change_journal() {
    let mut registry = SettingsRegistry::new();
    registry
        .register(
            SettingDescriptor::new("render.quality", SettingValue::String("medium".into()))
                .with_description("quality profile")
                .with_scope(SettingScope::Project),
        )
        .unwrap();
    registry
        .register(SettingDescriptor::new(
            "render.scale",
            SettingValue::Float(1.0),
        ))
        .unwrap();
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.names(), vec!["render.quality", "render.scale"]);
    assert_eq!(
        registry.descriptor("render.quality").unwrap().scope,
        SettingScope::Project
    );
    assert_eq!(
        registry.value("render.quality").unwrap(),
        SettingValue::String("medium".into())
    );
    assert_eq!(
        registry.source("render.quality").unwrap(),
        SettingValueSource::Default
    );

    assert!(
        registry
            .set_text(SettingLayer::ModuleDefaults, "render.quality", "low")
            .unwrap()
    );
    assert_eq!(
        registry.source("render.quality").unwrap(),
        SettingValueSource::Layer(SettingLayer::ModuleDefaults)
    );
    assert!(
        registry
            .set_text(SettingLayer::Project, "render.quality", "high")
            .unwrap()
    );
    assert!(
        registry
            .set_text(SettingLayer::PlatformProfile, "render.quality", "ultra")
            .unwrap()
    );
    assert!(
        registry
            .set_text(SettingLayer::User, "render.quality", "medium")
            .unwrap()
    );
    assert_eq!(registry.get_string("render.quality").unwrap(), "medium");
    assert_eq!(
        registry.source("render.quality").unwrap(),
        SettingValueSource::Layer(SettingLayer::User)
    );
    assert_eq!(
        registry
            .layer_value(SettingLayer::Project, "render.quality")
            .unwrap(),
        Some(SettingValue::String("high".into()))
    );

    // A shadowed lower layer still updates storage without changing the effective value.
    assert!(
        !registry
            .set_text(SettingLayer::Project, "render.quality", "low")
            .unwrap()
    );
    assert_eq!(registry.get_string("render.quality").unwrap(), "medium");

    let changes = registry.take_changes();
    assert_eq!(changes.len(), 4);
    assert_eq!(changes[0].old, SettingValue::String("medium".into()));
    assert_eq!(changes[0].new, SettingValue::String("low".into()));
    assert_eq!(
        changes[0].source,
        SettingValueSource::Layer(SettingLayer::ModuleDefaults)
    );
    assert_eq!(
        changes[3].source,
        SettingValueSource::Layer(SettingLayer::User)
    );

    assert!(
        registry
            .set_text(SettingLayer::TemporaryOverride, "render.scale", "0.5")
            .unwrap()
    );
    assert!(
        registry
            .set_text(SettingLayer::TemporaryOverride, "render.quality", "ultra")
            .unwrap()
    );
    assert!(
        registry
            .clear(SettingLayer::TemporaryOverride, "render.quality")
            .unwrap()
    );
    assert_eq!(
        registry.source("render.quality").unwrap(),
        SettingValueSource::Layer(SettingLayer::User)
    );
    let changes = registry.take_changes();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[1].new, SettingValue::String("ultra".into()));
    assert_eq!(changes[2].new, SettingValue::String("medium".into()));
    assert_eq!(
        changes[2].source,
        SettingValueSource::Layer(SettingLayer::User)
    );

    assert!(
        !registry
            .clear(SettingLayer::Project, "render.scale")
            .unwrap()
    );
    assert!(
        !registry
            .set_text(SettingLayer::User, "render.scale", "0.75")
            .unwrap()
    );
    assert_eq!(registry.get_float("render.scale").unwrap(), 0.5);
    assert!(
        registry
            .clear(SettingLayer::TemporaryOverride, "render.scale")
            .unwrap()
    );
    assert_eq!(registry.get_float("render.scale").unwrap(), 0.75);
    assert_eq!(
        registry.source("render.scale").unwrap(),
        SettingValueSource::Layer(SettingLayer::User)
    );
    assert_eq!(registry.take_changes().len(), 1);

    registry.freeze();
    assert!(registry.is_frozen());
    assert!(matches!(
        registry.register(SettingDescriptor::new(
            "render.extra",
            SettingValue::Bool(false)
        )),
        Err(SettingError::Frozen)
    ));
    assert!(
        registry
            .set_text(SettingLayer::User, "render.scale", "0.5")
            .unwrap()
    );
    assert_eq!(registry.take_changes().len(), 1);
}

#[test]
fn settings_validate_names_types_values_and_duplicates() {
    let mut registry = SettingsRegistry::new();
    for invalid in ["", "plain", ".x", "x.", "a..b", "a b.c"] {
        assert!(
            matches!(
                registry.register(SettingDescriptor::new(invalid, SettingValue::Bool(false))),
                Err(SettingError::InvalidName(_))
            ),
            "setting {invalid:?} should be rejected"
        );
    }
    assert!(matches!(
        registry.register(SettingDescriptor::new(
            "render.gamma",
            SettingValue::Float(f64::NAN)
        )),
        Err(SettingError::InvalidDefault { .. })
    ));
    registry
        .register(SettingDescriptor::new(
            "render.enabled",
            SettingValue::Bool(true),
        ))
        .unwrap();
    assert!(matches!(
        registry.register(SettingDescriptor::new(
            "render.enabled",
            SettingValue::Bool(false)
        )),
        Err(SettingError::DuplicateName(_))
    ));
    assert!(matches!(
        registry.set(SettingLayer::User, "render.enabled", SettingValue::Int(1)),
        Err(SettingError::TypeMismatch { .. })
    ));
    assert!(matches!(
        registry.set_text(SettingLayer::User, "render.enabled", "maybe"),
        Err(SettingError::InvalidValue { .. })
    ));
    assert!(matches!(
        registry.set(
            SettingLayer::User,
            "missing.setting",
            SettingValue::Bool(true)
        ),
        Err(SettingError::UnknownSetting(_))
    ));
}

#[test]
fn runtime_freezes_settings_and_rolls_back_optional_module_definitions() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(ModuleContributions::new().setting("core.language")),
            |services| {
                services.settings_mut().register(SettingDescriptor::new(
                    "core.language",
                    SettingValue::String("en".into()),
                ))?;
                services
                    .settings_mut()
                    .set_text(SettingLayer::Project, "core.language", "zh")?;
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
            .with_contributions(ModuleContributions::new().setting("optional.scale")),
            |services| {
                services.settings_mut().register(SettingDescriptor::new(
                    "optional.scale",
                    SettingValue::Float(1.0),
                ))?;
                services
                    .settings_mut()
                    .set_text(SettingLayer::User, "core.language", "fr")?;
                Err(resonate_runtime::RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert!(runtime.services().is_frozen());
    assert!(runtime.settings().is_frozen());
    assert!(runtime.settings().contains("core.language"));
    assert!(!runtime.settings().contains("optional.scale"));
    assert_eq!(
        runtime.settings().get_string("core.language").unwrap(),
        "zh"
    );
    assert_eq!(
        runtime.settings().source("core.language").unwrap(),
        SettingValueSource::Layer(SettingLayer::Project)
    );
    assert!(
        runtime
            .settings()
            .set_text(SettingLayer::User, "core.language", "ja")
            .unwrap()
    );
    let changes = runtime.settings().take_changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].old, SettingValue::String("zh".into()));
    assert_eq!(changes[1].new, SettingValue::String("ja".into()));
    assert_eq!(
        changes[1].source,
        SettingValueSource::Layer(SettingLayer::User)
    );
    runtime.shutdown().unwrap();
}
