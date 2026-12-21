use resonate_runtime::{
    ConsoleCommand, ConsoleCommandFlags, ConsoleError, ConsoleRegistry, CvarDescriptor, CvarError,
    CvarFlags, CvarRegistry, CvarValue, InitPhase, ModuleContributions, ModuleDescriptor,
    ModuleVersion, RuntimeBuilder,
};

#[test]
fn cvar_registration_typed_access_flags_and_change_journal() {
    let mut registry = CvarRegistry::new();
    registry
        .register(
            CvarDescriptor::new("render.enabled", CvarValue::Bool(true))
                .with_description("enable renderer")
                .with_flags(CvarFlags::ARCHIVE),
        )
        .unwrap();
    registry
        .register(CvarDescriptor::new("render.scale", CvarValue::Float(1.0)))
        .unwrap();
    registry
        .register(
            CvarDescriptor::new("render.build", CvarValue::Int(7)).with_flags(CvarFlags::READ_ONLY),
        )
        .unwrap();
    registry
        .register(CvarDescriptor::new(
            "game.name",
            CvarValue::String("default".into()),
        ))
        .unwrap();
    assert_eq!(registry.len(), 4);
    assert_eq!(
        registry.names(),
        vec![
            "game.name",
            "render.build",
            "render.enabled",
            "render.scale"
        ]
    );

    assert!(registry.get_bool("render.enabled").unwrap());
    assert_eq!(registry.get_float("render.scale").unwrap(), 1.0);
    assert_eq!(registry.get_int("render.build").unwrap(), 7);
    assert_eq!(registry.get_string("game.name").unwrap(), "default");
    assert!(matches!(
        registry.get_int("render.enabled"),
        Err(CvarError::TypeMismatch { .. })
    ));

    assert!(registry.set_text("render.enabled", "off").unwrap());
    assert!(
        !registry
            .set("render.enabled", CvarValue::Bool(false))
            .unwrap()
    );
    assert!(registry.set_text("render.scale", "1.5").unwrap());
    assert!(matches!(
        registry.set_text("render.scale", "NaN"),
        Err(CvarError::InvalidValue { .. })
    ));
    assert!(matches!(
        registry.set("render.scale", CvarValue::Bool(true)),
        Err(CvarError::TypeMismatch { .. })
    ));
    assert!(matches!(
        registry.set_text("render.build", "8"),
        Err(CvarError::ReadOnly(_))
    ));
    assert!(matches!(
        registry.set_text("render.enabled", "maybe"),
        Err(CvarError::InvalidValue { .. })
    ));
    assert!(matches!(
        registry.value("missing.var"),
        Err(CvarError::UnknownCvar(_))
    ));

    let changes = registry.take_changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].name, "render.enabled");
    assert_eq!(changes[0].old, CvarValue::Bool(true));
    assert_eq!(changes[0].new, CvarValue::Bool(false));
    assert_eq!(changes[1].name, "render.scale");
    assert_eq!(changes[1].new, CvarValue::Float(1.5));
    assert!(registry.take_changes().is_empty());

    assert!(registry.reset("render.scale").unwrap());
    let changes = registry.take_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].new, CvarValue::Float(1.0));

    registry.freeze();
    assert!(registry.is_frozen());
    assert!(matches!(
        registry.register(CvarDescriptor::new("render.extra", CvarValue::Bool(false))),
        Err(CvarError::Frozen)
    ));
    assert!(registry.set_text("game.name", "resonate").unwrap());
    assert_eq!(registry.take_changes().len(), 1);
}

#[test]
fn cvar_registration_rejects_invalid_duplicate_and_non_finite_defaults() {
    let mut registry = CvarRegistry::new();
    for invalid in [
        "",
        "plain",
        ".leading",
        "trailing.",
        "a..b",
        "a b.c",
        "a/b.c",
    ] {
        assert!(
            matches!(
                registry.register(CvarDescriptor::new(invalid, CvarValue::Bool(false))),
                Err(CvarError::InvalidName(_))
            ),
            "name {invalid:?} should be rejected"
        );
    }
    assert!(matches!(
        registry.register(CvarDescriptor::new(
            "render.gamma",
            CvarValue::Float(f64::INFINITY)
        )),
        Err(CvarError::InvalidDefault { .. })
    ));
    registry
        .register(CvarDescriptor::new("render.gamma", CvarValue::Float(2.2)))
        .unwrap();
    assert!(matches!(
        registry.register(CvarDescriptor::new("render.gamma", CvarValue::Float(1.0))),
        Err(CvarError::DuplicateName(_))
    ));
    assert!(matches!(
        registry.set("render.gamma", CvarValue::Float(f64::NAN)),
        Err(CvarError::InvalidValue { .. })
    ));
}

#[test]
fn console_registry_executes_commands_and_parses_quoted_lines() {
    let mut registry = ConsoleRegistry::new();
    registry
        .register(
            ConsoleCommand::new("debug.echo", |args| Ok(args.join("|")))
                .with_description("echo arguments")
                .with_usage("debug.echo <text...>"),
        )
        .unwrap();
    registry
        .register(
            ConsoleCommand::new("debug.sum", |args| {
                let mut total = 0i64;
                for arg in args {
                    total += arg
                        .parse::<i64>()
                        .map_err(|_| format!("not an integer: {arg}"))?;
                }
                Ok(total.to_string())
            })
            .with_flags(ConsoleCommandFlags::DEVELOPMENT_ONLY | ConsoleCommandFlags::CHEAT),
        )
        .unwrap();

    assert_eq!(
        registry
            .execute("debug.echo", &[String::from("a"), String::from("b")])
            .unwrap(),
        "a|b"
    );
    assert_eq!(
        registry
            .execute_line("debug.echo \"hello world\" 'two words'")
            .unwrap(),
        "hello world|two words"
    );
    assert_eq!(registry.execute_line("debug.sum 2 40").unwrap(), "42");
    assert!(matches!(
        registry.execute_line("debug.sum two"),
        Err(ConsoleError::CommandFailed { .. })
    ));
    assert!(matches!(
        registry.execute_line(""),
        Err(ConsoleError::InvalidLine(_))
    ));
    assert!(matches!(
        registry.execute_line("debug.echo \"unterminated"),
        Err(ConsoleError::InvalidLine(_))
    ));
    assert!(matches!(
        registry.execute_line("debug.echo trailing\\"),
        Err(ConsoleError::InvalidLine(_))
    ));
    assert!(matches!(
        registry.execute("missing.cmd", &[]),
        Err(ConsoleError::UnknownCommand(_))
    ));
    let dev = registry.command("debug.sum").unwrap();
    assert!(dev.flags.contains(ConsoleCommandFlags::CHEAT));
    assert!(dev.flags.hidden_in_release());
    assert!(
        !registry
            .command("debug.echo")
            .unwrap()
            .flags
            .hidden_in_release()
    );

    assert!(matches!(
        registry.register(ConsoleCommand::new("debug.echo", |_| Ok(String::new()))),
        Err(ConsoleError::DuplicateCommand(_))
    ));
    assert!(matches!(
        registry.register(ConsoleCommand::new("plain", |_| Ok(String::new()))),
        Err(ConsoleError::InvalidName(_))
    ));

    registry.freeze();
    assert!(matches!(
        registry.register(ConsoleCommand::new("debug.extra", |_| Ok(String::new()))),
        Err(ConsoleError::Frozen)
    ));
    assert_eq!(
        registry.execute_line("debug.echo frozen").unwrap(),
        "frozen"
    );
}

#[test]
fn runtime_freezes_console_registries_and_rolls_back_optional_module_definitions() {
    let mut builder = RuntimeBuilder::new();
    builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(
                    ModuleContributions::new()
                        .cvar("core.flag")
                        .console_command("core.status"),
                ),
            |services| {
                services
                    .cvars_mut()
                    .register(CvarDescriptor::new("core.flag", CvarValue::Bool(false)))?;
                services
                    .console_mut()
                    .register(ConsoleCommand::new("core.status", |_| Ok("ok".into())))?;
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
            .with_contributions(
                ModuleContributions::new()
                    .cvar("optional.flag")
                    .console_command("optional.cmd"),
            ),
            |services| {
                services
                    .cvars_mut()
                    .register(CvarDescriptor::new("optional.flag", CvarValue::Bool(true)))?;
                services
                    .console_mut()
                    .register(ConsoleCommand::new("optional.cmd", |_| Ok("nope".into())))?;
                Err(resonate_runtime::RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert!(runtime.services().is_frozen());
    assert!(runtime.cvars().is_frozen());
    assert!(runtime.console().is_frozen());
    assert!(runtime.cvars().contains("core.flag"));
    assert!(!runtime.cvars().contains("optional.flag"));
    assert!(runtime.console().contains("core.status"));
    assert!(!runtime.console().contains("optional.cmd"));
    assert!(runtime.cvars().set_text("core.flag", "true").unwrap());
    assert_eq!(runtime.cvars().take_changes().len(), 1);
    assert_eq!(runtime.console().execute_line("core.status").unwrap(), "ok");
    runtime.shutdown().unwrap();
}
