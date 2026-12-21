use std::sync::{Arc, Mutex};

use resonate_runtime::{
    InitPhase, ModuleContributions, ModuleDependency, ModuleDescriptor, ModuleVersion,
    RuntimeBuilder, RuntimeError, VersionRequirement,
};

fn descriptor(id: &str, version: ModuleVersion, phase: InitPhase) -> ModuleDescriptor {
    ModuleDescriptor::new(id, version, phase)
}

#[test]
fn module_version_parsing_and_requirements() {
    let version = ModuleVersion::parse("1.2.3").unwrap();
    assert_eq!(version, ModuleVersion::new(1, 2, 3));
    assert_eq!(version.to_string(), "1.2.3");
    assert!(ModuleVersion::parse("1.2").is_err());
    assert!(ModuleVersion::parse("1.2.x").is_err());

    assert!(VersionRequirement::Any.matches(version));
    assert!(VersionRequirement::AtLeast(version).matches(ModuleVersion::new(1, 2, 4)));
    assert!(!VersionRequirement::AtLeast(version).matches(ModuleVersion::new(1, 2, 2)));
    assert!(VersionRequirement::Exact(version).matches(version));
    assert!(!VersionRequirement::Exact(version).matches(ModuleVersion::new(1, 2, 4)));
}

#[test]
fn initializes_dependencies_before_dependents_and_respects_phases() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut builder = RuntimeBuilder::new();

    let l = log.clone();
    builder
        .register_module(
            descriptor(
                "renderer",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .with_dependency(ModuleDependency::required(
                "assets",
                VersionRequirement::AtLeast(ModuleVersion::new(1, 2, 0)),
            )),
            move |_| {
                l.lock().unwrap().push("init:renderer".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:renderer".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            descriptor(
                "assets",
                ModuleVersion::new(1, 3, 0),
                InitPhase::EngineServices,
            ),
            move |_| {
                l.lock().unwrap().push("init:assets".into());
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
            descriptor("platform", ModuleVersion::new(1, 0, 0), InitPhase::Platform),
            move |_| {
                l.lock().unwrap().push("init:platform".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:platform".into())
            },
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    let modules = runtime.active_modules().to_vec();
    assert_eq!(modules[0], "platform");
    let assets_index = modules.iter().position(|id| id == "assets").unwrap();
    let renderer_index = modules.iter().position(|id| id == "renderer").unwrap();
    assert!(assets_index < renderer_index);
    assert!(runtime.disabled_modules().is_empty());
    runtime.shutdown().unwrap();

    let entries = log.lock().unwrap().clone();
    let index = |name: &str| entries.iter().position(|entry| entry == name).unwrap();
    assert_eq!(index("init:platform"), 0);
    assert!(index("init:assets") < index("init:renderer"));
    assert_eq!(index("shutdown:platform"), 5);
}

#[test]
fn rejects_missing_version_phase_and_cyclic_dependencies_before_initialization() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let init_log = |log: &Arc<Mutex<Vec<String>>>| {
        let log = log.clone();
        move |_: &mut resonate_runtime::Services| {
            log.lock().unwrap().push("init".into());
            Ok(())
        }
    };

    let mut missing = RuntimeBuilder::new();
    missing
        .register_module(
            descriptor("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::any("missing")),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        missing.start(),
        Err(RuntimeError::ModuleDependencyMissing { .. })
    ));

    let mut mismatch = RuntimeBuilder::new();
    mismatch
        .register_module(
            descriptor("assets", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    mismatch
        .register_module(
            descriptor("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::required(
                    "assets",
                    VersionRequirement::Exact(ModuleVersion::new(2, 0, 0)),
                )),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        mismatch.start(),
        Err(RuntimeError::ModuleVersionMismatch { .. })
    ));

    let mut phase = RuntimeBuilder::new();
    phase
        .register_module(
            descriptor("early", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_dependency(ModuleDependency::any("late")),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    phase
        .register_module(
            descriptor("late", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        phase.start(),
        Err(RuntimeError::ModuleDependencyPhase { .. })
    ));

    let mut cyclic = RuntimeBuilder::new();
    cyclic
        .register_module(
            descriptor("a", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_dependency(ModuleDependency::any("b")),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    cyclic
        .register_module(
            descriptor("b", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_dependency(ModuleDependency::any("a")),
            init_log(&log),
            |_| {},
        )
        .unwrap();
    match cyclic.start() {
        Err(RuntimeError::ModuleDependencyCycle { modules }) => {
            assert_eq!(modules, vec!["a".to_string(), "b".to_string()]);
        }
        other => panic!("expected dependency cycle, got {other:?}"),
    }

    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn optional_failure_is_isolated_and_transactional() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut builder = RuntimeBuilder::new();

    let l = log.clone();
    builder
        .register_module(
            descriptor("base", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_contributions(ModuleContributions::new().service("base")),
            move |services| {
                l.lock().unwrap().push("init:base".into());
                services.provide("base", 1, 7u32)?;
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:base".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            descriptor(
                "plugin",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional()
            .with_contributions(ModuleContributions::new().service("plugin.leak")),
            move |services| {
                l.lock().unwrap().push("init:plugin".into());
                services.provide("plugin.leak", 1, 99u32)?;
                Err(RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:plugin".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            descriptor(
                "feature",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional()
            .with_dependency(ModuleDependency::any("plugin")),
            move |_| {
                l.lock().unwrap().push("init:feature".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:feature".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            descriptor(
                "observer",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .with_optional_dependency("plugin", VersionRequirement::Any),
            move |_| {
                l.lock().unwrap().push("init:observer".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:observer".into())
            },
        )
        .unwrap();

    let l = log.clone();
    builder
        .register_module(
            descriptor("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::any("base")),
            move |_| {
                l.lock().unwrap().push("init:game".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:game".into())
            },
        )
        .unwrap();

    let runtime = builder.start().unwrap();
    assert_eq!(runtime.state(), resonate_runtime::RuntimeState::Running);
    assert_eq!(
        runtime.active_modules(),
        &[
            "base".to_string(),
            "observer".to_string(),
            "game".to_string()
        ]
    );
    let disabled: Vec<&str> = runtime
        .disabled_modules()
        .iter()
        .map(|module| module.id.as_str())
        .collect();
    assert_eq!(disabled, vec!["plugin", "feature"]);
    assert!(runtime.resolve::<u32>("base", 1).is_ok());
    assert!(!runtime.services().contains("plugin.leak", 1));
    runtime.shutdown().unwrap();

    let entries = log.lock().unwrap().clone();
    assert!(!entries.contains(&"shutdown:plugin".to_string()));
    assert!(!entries.contains(&"init:feature".to_string()));
    assert!(entries.contains(&"shutdown:observer".to_string()));
    assert!(entries.contains(&"shutdown:game".to_string()));
}

#[test]
fn required_module_blocked_by_disabled_dependency_rolls_back() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut builder = RuntimeBuilder::new();

    let l = log.clone();
    builder
        .register_module(
            descriptor("base", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            move |_| {
                l.lock().unwrap().push("init:base".into());
                Ok(())
            },
            {
                let l = log.clone();
                move |_| l.lock().unwrap().push("shutdown:base".into())
            },
        )
        .unwrap();

    builder
        .register_module(
            descriptor(
                "plugin",
                ModuleVersion::new(1, 0, 0),
                InitPhase::EngineServices,
            )
            .optional(),
            |_| {
                Err(RuntimeError::InvalidModuleDescriptor {
                    message: "optional failure".into(),
                })
            },
            |_| {},
        )
        .unwrap();

    builder
        .register_module(
            descriptor("game", ModuleVersion::new(1, 0, 0), InitPhase::RuntimeGame)
                .with_dependency(ModuleDependency::any("plugin")),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();

    assert!(matches!(
        builder.start(),
        Err(RuntimeError::ModuleDependencyDisabled { .. })
    ));
    assert_eq!(*log.lock().unwrap(), vec!["init:base", "shutdown:base"]);
}

#[test]
fn registration_rejects_empty_ids_and_duplicates() {
    let mut builder = RuntimeBuilder::new();
    assert!(matches!(
        builder.register_module(
            descriptor("", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {}
        ),
        Err(RuntimeError::InvalidModuleDescriptor { .. })
    ));
    assert!(matches!(
        builder.register_module(
            descriptor("x", ModuleVersion::new(1, 0, 0), InitPhase::Core)
                .with_dependency(ModuleDependency::any("")),
            |_| Ok(()),
            |_| {}
        ),
        Err(RuntimeError::InvalidModuleDescriptor { .. })
    ));
    builder
        .register_module(
            descriptor("x", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        builder.register_module(
            descriptor("x", ModuleVersion::new(2, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {}
        ),
        Err(RuntimeError::DuplicateModule(_))
    ));
}
