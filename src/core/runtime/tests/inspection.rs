use std::sync::Arc;

use resonate_runtime::{
    CapabilityDescriptor, ConsoleCommand, ConsoleCommandFlags, CvarDescriptor, CvarFlags,
    CvarValue, ExtensionPointSpec, InitPhase, ModuleContributions, ModuleDescriptor, ModuleVersion,
    RuntimeBuilder, RuntimeState, SettingDescriptor, SettingValue, UriSchemeRegistration,
    UriSchemeResolver,
};

struct ResResolver;

impl UriSchemeResolver for ResResolver {
    fn resolve(&self, uri: &str) -> Result<String, String> {
        let rest = uri
            .strip_prefix("res://")
            .ok_or_else(|| "expected res://".to_string())?;
        Ok(format!("asset:{rest}"))
    }
}

#[test]
fn runtime_inspection_reports_modules_services_and_frozen_registries() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 2, 3), InitPhase::Core)
                .with_contributions(
                    ModuleContributions::new()
                        .service("core.clock")
                        .extension_point("render.effects")
                        .extension_contribution("render.effects", "bloom")
                        .uri_scheme("res")
                        .cvar("core.enabled")
                        .console_command("core.status")
                        .setting("core.language")
                        .capability("platform.hdr"),
                ),
            |services| {
                services.provide("core.clock", 1, 42u64)?;
                services
                    .extensions_mut()
                    .define_point(ExtensionPointSpec::new("render.effects", 2))?;
                services
                    .extensions_mut()
                    .register("render.effects", "bloom", "core", 7u32)?;
                services.uri_schemes_mut().register(
                    UriSchemeRegistration::new("res", Arc::new(ResResolver))
                        .with_description("asset resources")
                        .with_source("core"),
                )?;
                services.cvars_mut().register(
                    CvarDescriptor::new("core.enabled", CvarValue::Bool(true))
                        .with_description("core toggle")
                        .with_flags(CvarFlags::ARCHIVE),
                )?;
                services.console_mut().register(
                    ConsoleCommand::new("core.status", |_| Ok("ok".into()))
                        .with_description("show core status")
                        .with_usage("core.status")
                        .with_flags(ConsoleCommandFlags::DEVELOPMENT_ONLY),
                )?;
                services.settings_mut().register(
                    SettingDescriptor::new("core.language", SettingValue::String("en".into()))
                        .with_description("UI language"),
                )?;
                services
                    .capabilities_mut()
                    .define(CapabilityDescriptor::new("platform.hdr"))?;
                services.capabilities().publish("platform.hdr", true)?;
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
            |_| {
                Err(resonate_runtime::RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(resonate_runtime::ModuleDependency::any("core")),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    let inspection = runtime.inspect();
    assert_eq!(inspection.state, RuntimeState::Running);
    assert_eq!(
        inspection.active_modules,
        vec!["core".to_string(), "game".to_string()]
    );
    assert_eq!(inspection.disabled_modules.len(), 1);
    assert_eq!(inspection.disabled_modules[0].id, "optional");

    assert_eq!(inspection.services.len(), 1);
    assert_eq!(inspection.services[0].name, "core.clock");
    assert_eq!(inspection.services[0].version, 1);

    assert_eq!(inspection.extension_points.len(), 1);
    assert_eq!(inspection.extension_points[0].id, "render.effects");
    assert_eq!(inspection.extension_points[0].interface_version, 2);
    assert_eq!(inspection.extension_contributions.len(), 1);
    assert_eq!(
        inspection.extension_contributions[0].point_id,
        "render.effects"
    );
    assert_eq!(inspection.extension_contributions[0].key, "bloom");
    assert_eq!(inspection.extension_contributions[0].source, "core");

    assert_eq!(inspection.uri_schemes.len(), 1);
    assert_eq!(inspection.uri_schemes[0].scheme, "res");
    assert_eq!(inspection.uri_schemes[0].source, "core");

    assert_eq!(inspection.cvars.len(), 1);
    assert_eq!(inspection.cvars[0].name, "core.enabled");
    assert_eq!(inspection.cvars[0].description, "core toggle");
    assert!(inspection.cvars[0].flags.contains(CvarFlags::ARCHIVE));

    assert_eq!(inspection.console_commands.len(), 1);
    assert_eq!(inspection.console_commands[0].name, "core.status");
    assert_eq!(
        inspection.console_commands[0].description,
        "show core status"
    );
    assert_eq!(inspection.console_commands[0].usage, "core.status");
    assert!(
        inspection.console_commands[0]
            .flags
            .contains(ConsoleCommandFlags::DEVELOPMENT_ONLY)
    );

    assert_eq!(inspection.settings.len(), 1);
    assert_eq!(inspection.settings[0].name, "core.language");
    assert_eq!(inspection.settings[0].description, "UI language");

    assert_eq!(inspection.capability_definitions.len(), 1);
    assert_eq!(inspection.capability_definitions[0].id, "platform.hdr");
    assert_eq!(inspection.capabilities.generation(), 1);
    assert!(
        *inspection
            .capabilities
            .query::<bool>("platform.hdr")
            .unwrap()
            .unwrap()
    );
    runtime.shutdown().unwrap();
}
