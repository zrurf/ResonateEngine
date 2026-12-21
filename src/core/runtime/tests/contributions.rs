use std::sync::{Arc, Mutex};

use resonate_runtime::{
    CvarDescriptor, CvarValue, ExtensionCardinality, ExtensionPointSpec, InitPhase,
    ModuleContributions, ModuleDependency, ModuleDescriptor, ModuleVersion, RuntimeBuilder,
    RuntimeError,
};

#[test]
fn undeclared_service_fails_module_and_rolls_back_previous_modules() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut builder = RuntimeBuilder::new();
    let l = log.clone();
    builder
        .register_module(
            ModuleDescriptor::new("first", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(ModuleContributions::new().service("declared.service")),
            move |services| {
                l.lock().unwrap().push("init:first".into());
                services.provide("declared.service", 1, 1u32)?;
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:first".into())
            },
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new("second", ModuleVersion::new(1, 0, 0), InitPhase::Platform),
            |services| {
                services.provide("undeclared.service", 1, 2u32)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();

    let error = match builder.start() {
        Ok(_) => panic!("undeclared service must fail startup"),
        Err(error) => error,
    };
    assert!(matches!(
        error,
        RuntimeError::ModuleUndeclaredContribution {
            ref module,
            kind: "service",
            ref id,
        } if module == "second" && id == "undeclared.service"
    ));
    assert_eq!(*log.lock().unwrap(), vec!["init:first", "shutdown:first"]);
}

#[test]
fn optional_module_undeclared_contribution_is_rolled_back_and_disabled() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("base", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(ModuleContributions::new().cvar("base.flag")),
            |services| {
                services
                    .cvars_mut()
                    .register(CvarDescriptor::new("base.flag", CvarValue::Bool(true)))?;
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
            .optional(),
            |services| {
                services
                    .cvars_mut()
                    .register(CvarDescriptor::new("optional.flag", CvarValue::Bool(false)))?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::any("base")),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert!(runtime.cvars().contains("base.flag"));
    assert!(!runtime.cvars().contains("optional.flag"));
    assert_eq!(runtime.active_modules(), &["base", "game"]);
    assert_eq!(runtime.disabled_modules().len(), 1);
    assert_eq!(runtime.disabled_modules()[0].id, "optional");
    assert!(
        runtime.disabled_modules()[0]
            .reason
            .contains("undeclared CVar 'optional.flag'")
    );
    runtime.shutdown().unwrap();
}

#[test]
fn extension_override_requires_declared_contribution_and_rolls_back() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new(
                "owner",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .with_contributions(
                ModuleContributions::new()
                    .extension_point("render.effects")
                    .extension_contribution("render.effects", "bloom"),
            ),
            |services| {
                services.extensions_mut().define_point(
                    ExtensionPointSpec::new("render.effects", 1)
                        .with_cardinality(ExtensionCardinality::Multiple)
                        .allowing_override(),
                )?;
                services
                    .extensions_mut()
                    .register("render.effects", "bloom", "owner", 1u32)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new("rogue", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .optional(),
            |services| {
                services
                    .extensions_mut()
                    .register("render.effects", "bloom", "rogue", 2u32)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new(
                "override",
                ModuleVersion::new(1, 0, 0),
                InitPhase::RuntimeGame,
            )
            .with_contributions(
                ModuleContributions::new().extension_contribution("render.effects", "bloom"),
            ),
            |services| {
                services
                    .extensions_mut()
                    .register("render.effects", "bloom", "override", 3u32)?;
                Ok(())
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert_eq!(runtime.disabled_modules().len(), 1);
    assert_eq!(runtime.disabled_modules()[0].id, "rogue");
    assert!(
        runtime.disabled_modules()[0]
            .reason
            .contains("undeclared extension contribution 'render.effects:bloom'")
    );
    let value = runtime
        .extensions()
        .resolve::<u32>("render.effects", "bloom")
        .unwrap();
    assert_eq!(*value, 3);
    let contributions = runtime
        .extensions()
        .contributions("render.effects")
        .unwrap();
    assert_eq!(contributions.len(), 1);
    assert_eq!(contributions[0].source, "override");
    runtime.shutdown().unwrap();
}
