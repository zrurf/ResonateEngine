use std::sync::{Arc, Mutex};

use resonate_runtime::{
    ExtensionCardinality, ExtensionError, ExtensionLifecycle, ExtensionPointSpec,
    ExtensionRegistry, InitPhase, ModuleContributions, ModuleDescriptor, ModuleVersion,
    RuntimeBuilder, RuntimeError, UriSchemeError, UriSchemeRegistration, UriSchemeRegistry,
    UriSchemeResolver,
};

struct TestResolver;

impl UriSchemeResolver for TestResolver {
    fn resolve(&self, uri: &str) -> Result<String, String> {
        if uri.contains("bad") {
            return Err("bad target".into());
        }
        Ok(uri.to_ascii_lowercase())
    }
}

struct RuntimeResolver;

impl UriSchemeResolver for RuntimeResolver {
    fn resolve(&self, uri: &str) -> Result<String, String> {
        let Some(rest) = uri.strip_prefix("res://") else {
            return Err("expected res://".into());
        };
        Ok(format!("asset:{rest}"))
    }
}

#[test]
fn extension_points_register_resolve_and_report_metadata() {
    let mut registry = ExtensionRegistry::new();
    registry
        .define_point(
            ExtensionPointSpec::new("render.effects", 2).with_lifecycle(ExtensionLifecycle::Engine),
        )
        .unwrap();
    registry
        .register("render.effects", "bloom", "render", 10u32)
        .unwrap();
    registry
        .register("render.effects", "tonemap", "postfx", 20u32)
        .unwrap();

    assert_eq!(
        *registry.resolve::<u32>("render.effects", "bloom").unwrap(),
        10
    );
    let contributions = registry.contributions("render.effects").unwrap();
    assert_eq!(contributions.len(), 2);
    assert_eq!(contributions[0].key, "bloom");
    assert_eq!(contributions[0].source, "render");
    assert_eq!(contributions[0].interface_version, 2);
    assert_eq!(contributions[1].key, "tonemap");
    assert_eq!(contributions[1].source, "postfx");
    assert_eq!(registry.contribution_count(), 2);

    assert!(matches!(
        registry.register("render.effects", "bloom", "other", 30u32),
        Err(ExtensionError::Conflict { .. })
    ));
    assert!(matches!(
        registry.register("missing.point", "k", "source", 1u32),
        Err(ExtensionError::UnknownPoint(_))
    ));
    assert!(matches!(
        registry.resolve::<String>("render.effects", "bloom"),
        Err(ExtensionError::TypeMismatch { .. })
    ));
    assert!(matches!(
        registry.resolve_single::<u32>("render.effects"),
        Err(ExtensionError::CardinalityMismatch { .. })
    ));
    assert!(matches!(
        registry.register("render.effects", "bloom", " ", 1u32),
        Err(ExtensionError::InvalidSource { .. })
    ));
}

#[test]
fn single_point_conflicts_unless_override_is_declared() {
    let mut registry = ExtensionRegistry::new();
    registry
        .define_point(
            ExtensionPointSpec::new("render.backend", 1)
                .with_cardinality(ExtensionCardinality::Single),
        )
        .unwrap();
    registry
        .register("render.backend", "primary", "core", "vulkan".to_string())
        .unwrap();
    assert_eq!(
        *registry.resolve_single::<String>("render.backend").unwrap(),
        "vulkan"
    );
    assert!(matches!(
        registry.register("render.backend", "other", "game", "dx12".to_string()),
        Err(ExtensionError::Conflict { .. })
    ));

    registry
        .define_point(
            ExtensionPointSpec::new("render.override", 1)
                .with_cardinality(ExtensionCardinality::Single)
                .allowing_override(),
        )
        .unwrap();
    registry
        .register("render.override", "first", "mod_a", 1u32)
        .unwrap();
    registry
        .register("render.override", "second", "mod_b", 2u32)
        .unwrap();
    assert_eq!(
        *registry.resolve_single::<u32>("render.override").unwrap(),
        2
    );
    let contributions = registry.contributions("render.override").unwrap();
    assert_eq!(contributions.len(), 1);
    assert_eq!(contributions[0].key, "second");
    assert_eq!(contributions[0].source, "mod_b");
}

#[test]
fn frozen_extension_registry_rejects_mutations() {
    let mut registry = ExtensionRegistry::new();
    registry
        .define_point(ExtensionPointSpec::new("frozen.point", 1))
        .unwrap();
    registry.freeze();
    assert!(registry.is_frozen());
    assert!(matches!(
        registry.define_point(ExtensionPointSpec::new("new.point", 1)),
        Err(ExtensionError::Frozen)
    ));
    assert!(matches!(
        registry.register("frozen.point", "k", "source", 1u32),
        Err(ExtensionError::Frozen)
    ));
}

#[test]
fn uri_scheme_registry_validates_normalizes_conflicts_and_resolves() {
    let mut registry = UriSchemeRegistry::new();
    registry
        .register(
            UriSchemeRegistration::new("RES", Arc::new(TestResolver))
                .with_description("asset resources")
                .with_source("assets"),
        )
        .unwrap();
    assert!(registry.contains("res"));
    assert!(registry.contains("RES"));
    let info = registry.info("Res").unwrap();
    assert_eq!(info.scheme, "res");
    assert_eq!(info.description, "asset resources");
    assert_eq!(info.source, "assets");
    assert_eq!(registry.schemes().len(), 1);
    assert_eq!(registry.resolve("RES://Foo/Bar").unwrap(), "res://foo/bar");

    assert!(matches!(
        registry.register(
            UriSchemeRegistration::new("res", Arc::new(TestResolver)).with_source("other")
        ),
        Err(UriSchemeError::DuplicateScheme { .. })
    ));
    for invalid in ["", "1res", "re/s", "re s", "ré"] {
        let result = registry.register(
            UriSchemeRegistration::new(invalid, Arc::new(TestResolver)).with_source("test"),
        );
        assert!(
            matches!(result, Err(UriSchemeError::InvalidScheme(_))),
            "scheme {invalid:?} should be rejected"
        );
    }
    assert!(matches!(
        registry.register(UriSchemeRegistration::new("plain", Arc::new(TestResolver))),
        Err(UriSchemeError::InvalidSource(_))
    ));
    assert!(matches!(
        registry.resolve("no-scheme"),
        Err(UriSchemeError::MissingScheme(_))
    ));
    assert!(matches!(
        registry.resolve("unknown://value"),
        Err(UriSchemeError::UnknownScheme(_))
    ));
    assert!(matches!(
        registry.resolve("res://bad"),
        Err(UriSchemeError::ResolverFailed { .. })
    ));

    registry.freeze();
    assert!(matches!(
        registry.register(
            UriSchemeRegistration::new("new", Arc::new(TestResolver)).with_source("test")
        ),
        Err(UriSchemeError::Frozen)
    ));
}

#[test]
fn runtime_freezes_registries_and_rolls_back_optional_module_contributions() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut builder = RuntimeBuilder::new();

    let l = log.clone();
    builder
        .register_module(
            ModuleDescriptor::new("assets", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(
                    ModuleContributions::new()
                        .extension_point("assets.formats")
                        .extension_contribution("assets.formats", "res")
                        .uri_scheme("res")
                        .service("asset.count"),
                ),
            move |services| {
                l.lock().unwrap().push("init:assets".into());
                services
                    .extensions_mut()
                    .define_point(ExtensionPointSpec::new("assets.formats", 1))?;
                services
                    .extensions_mut()
                    .register("assets.formats", "res", "assets", 1u32)?;
                services.uri_schemes_mut().register(
                    UriSchemeRegistration::new("res", Arc::new(RuntimeResolver))
                        .with_source("assets"),
                )?;
                services.provide("asset.count", 1, 4u32)?;
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:assets".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            ModuleDescriptor::new(
                "optional",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional()
            .with_contributions(
                ModuleContributions::new()
                    .extension_point("optional.point")
                    .extension_contribution("assets.formats", "optional")
                    .uri_scheme("optional")
                    .service("optional.service"),
            ),
            move |services| {
                l.lock().unwrap().push("init:optional".into());
                services
                    .extensions_mut()
                    .define_point(ExtensionPointSpec::new("optional.point", 1))?;
                services.extensions_mut().register(
                    "assets.formats",
                    "optional",
                    "optional",
                    2u32,
                )?;
                services.uri_schemes_mut().register(
                    UriSchemeRegistration::new("optional", Arc::new(TestResolver))
                        .with_source("optional"),
                )?;
                services.provide("optional.service", 1, 9u32)?;
                Err(RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:optional".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            ModuleDescriptor::new("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame),
            move |services| {
                l.lock().unwrap().push("init:game".into());
                let value = services
                    .extensions()
                    .resolve::<u32>("assets.formats", "res")?;
                assert_eq!(*value, 1);
                assert_eq!(services.uri_schemes().resolve("res://hero")?, "asset:hero");
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:game".into())
            },
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert!(runtime.services().is_frozen());
    assert!(runtime.extensions().is_frozen());
    assert!(runtime.uri_schemes().is_frozen());
    assert_eq!(runtime.extensions().point_count(), 1);
    assert_eq!(runtime.extensions().contribution_count(), 1);
    assert!(runtime.extensions().point("optional.point").is_none());
    assert!(runtime.uri_schemes().contains("res"));
    assert!(!runtime.uri_schemes().contains("optional"));
    assert!(!runtime.services().contains("optional.service", 1));
    assert_eq!(*runtime.resolve::<u32>("asset.count", 1).unwrap(), 4);
    assert_eq!(runtime.disabled_modules().len(), 1);
    assert_eq!(runtime.disabled_modules()[0].id, "optional");
    runtime.shutdown().unwrap();
}
