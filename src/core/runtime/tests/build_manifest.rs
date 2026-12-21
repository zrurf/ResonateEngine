use std::sync::{Arc, Mutex};

use resonate_runtime::{
    InitPhase, ModuleBuildContributions, ModuleBuildEntry, ModuleBuildManifest,
    ModuleBuildManifestError, ModuleBuildModule, ModuleContributions, ModuleDependency,
    ModuleDescriptor, ModuleVersion, RuntimeBuilder, RuntimeError, VersionRequirement,
};

const RUST_MANIFEST_JSON: &str = r#"{
  "schema": 1,
  "entry": {
    "kind": "rust-entry",
    "package": "game-entry",
    "name": "demo_game",
    "artifact": ".build/gen/rust/game-entry/demo_game.dll",
    "crate_type": "cdylib"
  },
  "modules": [
    {
      "id": "demo.a",
      "version": "1.2.0",
      "package": "mod-a",
      "language": "rust",
      "registration": "register",
      "cargo_package": "mod-a",
      "crate": "mod_a",
      "contributions": {
        "services": ["a.service"],
        "cvars": ["a.flag"]
      },
      "dependencies": [
        {
          "id": "demo.base",
          "version": ">=1.0.0"
        }
      ],
      "features": ["extra"],
      "no_default_features": true
    },
    {
      "id": "demo.base",
      "version": "1.0.0",
      "package": "mod-base",
      "language": "rust",
      "crate": "mod_base"
    }
  ]
}"#;

fn rust_manifest(modules: &str) -> String {
    format!(
        r#"{{
          "schema": 1,
          "entry": {{
            "kind": "rust-entry",
            "package": "game-entry",
            "name": "demo_game",
            "artifact": "demo_game.dll",
            "crate_type": "cdylib"
          }},
          "modules": [{modules}]
        }}"#
    )
}

#[test]
fn parses_rust_and_csharp_build_manifests_and_roundtrips() {
    let manifest = ModuleBuildManifest::parse(RUST_MANIFEST_JSON).unwrap();
    assert_eq!(manifest.schema, 1);
    assert_eq!(manifest.entry.kind, "rust-entry");
    assert_eq!(manifest.entry.package, "game-entry");
    assert_eq!(manifest.entry.name, "demo_game");
    assert_eq!(manifest.entry.crate_type.as_deref(), Some("cdylib"));
    assert_eq!(manifest.modules.len(), 2);
    let module = &manifest.modules[0];
    assert_eq!(module.id, "demo.a");
    assert_eq!(module.version, "1.2.0");
    assert_eq!(module.language, "rust");
    assert_eq!(module.registration.as_deref(), Some("register"));
    assert_eq!(module.cargo_package.as_deref(), Some("mod-a"));
    assert_eq!(module.crate_name.as_deref(), Some("mod_a"));
    assert_eq!(module.contributions.services, vec!["a.service"]);
    assert_eq!(module.contributions.cvars, vec!["a.flag"]);
    assert!(module.contributions.settings.is_empty());
    assert_eq!(module.dependencies.len(), 1);
    assert_eq!(module.dependencies[0].id, "demo.base");
    assert_eq!(module.dependencies[0].version, ">=1.0.0");
    assert!(!module.dependencies[0].optional);
    assert_eq!(module.features, vec!["extra"]);
    assert!(module.no_default_features);
    let encoded = serde_json::to_string(&manifest).unwrap();
    assert_eq!(ModuleBuildManifest::parse(&encoded).unwrap(), manifest);

    let csharp = ModuleBuildManifest::parse(
        r#"{
          "schema": 1,
          "entry": {
            "kind": "csharp-game-assembly",
            "package": "game-assembly",
            "name": "Resonate.GameAssembly",
            "artifact": "Resonate.GameAssembly.dll"
          },
          "modules": [
            {
              "id": "demo.a",
              "version": "1.0.0",
              "package": "module-a",
              "language": "csharp",
              "project": "packages/module-a/ModuleA.csproj",
              "contributions": {"services": ["demo.a.service"]},
              "dependencies": [
                {"id": "demo.optional", "version": "*", "optional": true}
              ]
            }
          ]
        }"#,
    )
    .unwrap();
    assert_eq!(csharp.entry.kind, "csharp-game-assembly");
    assert!(csharp.entry.crate_type.is_none());
    let module = &csharp.modules[0];
    assert_eq!(module.language, "csharp");
    assert_eq!(
        module.project.as_deref(),
        Some("packages/module-a/ModuleA.csproj")
    );
    assert_eq!(module.contributions.services, vec!["demo.a.service"]);
    assert!(module.dependencies[0].optional);
}

#[test]
fn validates_build_manifest_schema_modules_dependencies_and_cycles() {
    assert!(matches!(
        ModuleBuildManifest::parse("{"),
        Err(ModuleBuildManifestError::Json(_))
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(
            &rust_manifest(
                r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a"}"#
            )
            .replace("\"schema\": 1", "\"schema\": 2")
        ),
        Err(ModuleBuildManifestError::UnsupportedSchema(2))
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a"},
               {"id":"demo.a","version":"1.0.0","package":"b","language":"rust","crate":"mod_b"}"#
        )),
        Err(ModuleBuildManifestError::DuplicateModuleId(id)) if id == "demo.a"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a"},
               {"id":"demo.b","version":"1.0.0","package":"b","language":"rust","crate":"mod_a"}"#
        )),
        Err(ModuleBuildManifestError::DuplicateCrateName(name)) if name == "mod_a"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a",
                "dependencies":[{"id":"demo.missing","version":"*"}]}"#
        )),
        Err(ModuleBuildManifestError::MissingDependency { module, dependency })
            if module == "demo.a" && dependency == "demo.missing"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a",
                "dependencies":[{"id":"demo.b","version":">=2.0.0"}]},
               {"id":"demo.b","version":"1.0.0","package":"b","language":"rust","crate":"mod_b"}"#
        )),
        Err(ModuleBuildManifestError::VersionMismatch { module, dependency, .. })
            if module == "demo.a" && dependency == "demo.b"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a",
                "dependencies":[{"id":"demo.b","version":"*"}]},
               {"id":"demo.b","version":"1.0.0","package":"b","language":"rust","crate":"mod_b",
                "dependencies":[{"id":"demo.a","version":"*"}]}"#
        )),
        Err(ModuleBuildManifestError::DependencyCycle { modules })
            if modules == vec!["demo.a".to_string(), "demo.b".to_string()]
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust","crate":"mod_a",
                "dependencies":[{"id":"demo.a","version":"bad"}]}"#
        )),
        Err(ModuleBuildManifestError::InvalidDependency { dependency, .. }) if dependency == "demo.a"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"rust"}"#
        )),
        Err(ModuleBuildManifestError::InvalidModule { module, .. }) if module == "demo.a"
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(&rust_manifest(
            r#"{"id":"demo.a","version":"1.0.0","package":"a","language":"wasm","crate":"mod_a"}"#
        )),
        Err(ModuleBuildManifestError::InvalidModule { .. })
    ));
    assert!(matches!(
        ModuleBuildManifest::parse(
            r#"{"schema":1,"entry":{"kind":"rust-entry","package":"p","name":"n","artifact":""},"modules":[]}"#
        ),
        Err(ModuleBuildManifestError::InvalidEntry(_))
    ));
}

#[test]
fn runtime_validates_and_exposes_build_manifest() {
    let manifest = ModuleBuildManifest::parse(RUST_MANIFEST_JSON).unwrap();
    let mut builder = RuntimeBuilder::new().with_build_manifest(manifest.clone());
    builder
        .register_module(
            ModuleDescriptor::new("demo.base", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    builder
        .register_module(
            ModuleDescriptor::new(
                "demo.a",
                ModuleVersion::new(1, 2, 0),
                InitPhase::EngineServices,
            )
            .with_dependency(ModuleDependency::required(
                "demo.base",
                VersionRequirement::AtLeast(ModuleVersion::new(1, 0, 0)),
            ))
            .with_contributions(
                ModuleContributions::new()
                    .service("a.service")
                    .cvar("a.flag"),
            ),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    let runtime = builder.start().unwrap();
    assert_eq!(runtime.build_manifest(), Some(&manifest));
    assert_eq!(runtime.inspect().build_manifest.as_ref(), Some(&manifest));
    runtime.shutdown().unwrap();

    let mut missing_builder = RuntimeBuilder::new().with_build_manifest(manifest.clone());
    missing_builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        missing_builder.start(),
        Err(RuntimeError::BuildManifest(
            ModuleBuildManifestError::MissingRuntimeModule(id)
        )) if id == "demo.a"
    ));

    let mut mismatch_builder = RuntimeBuilder::new().with_build_manifest(manifest);
    mismatch_builder
        .register_module(
            ModuleDescriptor::new("demo.base", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    mismatch_builder
        .register_module(
            ModuleDescriptor::new(
                "demo.a",
                ModuleVersion::new(1, 2, 0),
                InitPhase::EngineServices,
            )
            .with_dependency(ModuleDependency::required(
                "demo.base",
                VersionRequirement::AtLeast(ModuleVersion::new(1, 0, 0)),
            )),
            |_| Ok(()),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        mismatch_builder.start(),
        Err(RuntimeError::BuildManifest(
            ModuleBuildManifestError::MetadataMismatch { module, field }
        )) if module == "demo.a" && field == "services"
    ));

    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let init_log = Arc::clone(&log);
    let duplicate_module = ModuleBuildModule {
        id: "demo.a".into(),
        version: "1.0.0".into(),
        package: "a".into(),
        language: "rust".into(),
        registration: None,
        cargo_package: None,
        crate_name: Some("mod_a".into()),
        project: None,
        contributions: ModuleBuildContributions::default(),
        dependencies: Vec::new(),
        features: Vec::new(),
        no_default_features: false,
    };
    let invalid = ModuleBuildManifest {
        schema: 1,
        entry: ModuleBuildEntry {
            kind: "rust-entry".into(),
            package: "entry".into(),
            name: "entry".into(),
            artifact: "entry.dll".into(),
            crate_type: Some("cdylib".into()),
        },
        modules: vec![duplicate_module.clone(), duplicate_module],
    };
    let mut builder = RuntimeBuilder::new().with_build_manifest(invalid);
    builder
        .register_module(
            ModuleDescriptor::new("core", ModuleVersion::new(1, 0, 0), InitPhase::Core),
            move |_| {
                init_log.lock().unwrap().push("init:core".into());
                Ok(())
            },
            |_| {},
        )
        .unwrap();
    let error = builder.start().unwrap_err();
    assert!(matches!(
        error,
        RuntimeError::BuildManifest(ModuleBuildManifestError::DuplicateModuleId(id)) if id == "demo.a"
    ));
    assert!(log.lock().unwrap().is_empty());
}
