use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use resonate_abi::{
    ABI_VERSION, ComponentColumnView, ManagedSystemEntry, ManagedSystemInvocation,
    STATUS_INVALID_ARGUMENT, STATUS_INVALID_ENTITY, STATUS_MANAGED_EXCEPTION, STATUS_OK,
    STATUS_UNKNOWN_SYSTEM, STATUS_UNSUPPORTED_VERSION,
};
use resonate_clr::{
    ClrError, CoreClrHost, CoreClrHostConfig, HostFxrSource, UpdateUnitManifestVerifier,
    discover_hostfxr, verify_update_unit_manifest,
};
use resonate_ecs::{CommandBuffer, ComponentValue, Phase, QueryFilter, SystemSpec, World};
use resonate_events::EventType;
use resonate_runtime::{ManagedSystemDispatcher, PhaseEvents, Session};
use resonate_schemas::EntityHandle;
use resonate_schemas::{ComponentType, TypeLayout, stable_type_id};

const TYPE_NAME: &str = "Resonate.GameAssembly.NativeExports, Resonate.GameAssembly";

fn find_file(directory: &Path, file_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(directory).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, file_name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name) {
            return Some(path);
        }
    }
    None
}

struct TestHost {
    host: CoreClrHost,
    assembly: PathBuf,
}

fn shared_host() -> Option<&'static TestHost> {
    static HOST: OnceLock<Option<TestHost>> = OnceLock::new();
    HOST.get_or_init(|| {
        if Command::new("dotnet").arg("--version").output().is_err() {
            eprintln!("skipping CoreCLR host test: dotnet SDK not found");
            return None;
        }
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let project = repo_root.join("src/sdk/samples/game-assembly/Resonate.GameAssembly.csproj");
        let build = Command::new("dotnet")
            .args([
                "build",
                project.to_str().unwrap(),
                "--nologo",
                "-c",
                "Debug",
            ])
            .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
            .output()
            .expect("failed to run dotnet build");
        assert!(
            build.status.success(),
            "dotnet build failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let bin_root = repo_root.join(".build/intermediates/csharp/Resonate.GameAssembly/bin");
        let runtime_config = find_file(&bin_root, "Resonate.GameAssembly.runtimeconfig.json")
            .expect("sample runtimeconfig.json was not produced");
        let output_dir = runtime_config.parent().unwrap().to_path_buf();
        let assembly = output_dir.join("Resonate.GameAssembly.dll");
        assert!(assembly.is_file(), "missing {}", assembly.display());
        let host = CoreClrHost::initialize(&runtime_config).expect("CoreCLR initialization failed");
        Some(TestHost { host, assembly })
    })
    .as_ref()
}

fn shared_hotfix_assembly() -> Option<&'static PathBuf> {
    static HOTFIX: OnceLock<Option<PathBuf>> = OnceLock::new();
    HOTFIX
        .get_or_init(|| {
            if Command::new("dotnet").arg("--version").output().is_err() {
                eprintln!("skipping hotfix test: dotnet SDK not found");
                return None;
            }
            let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
            let project = repo_root.join("src/sdk/samples/hotfix-assembly/Resonate.Hotfix.csproj");
            let build = Command::new("dotnet")
                .args([
                    "build",
                    project.to_str().unwrap(),
                    "--nologo",
                    "-c",
                    "Debug",
                ])
                .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
                .output()
                .expect("failed to run dotnet build");
            assert!(
                build.status.success(),
                "hotfix dotnet build failed\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&build.stdout),
                String::from_utf8_lossy(&build.stderr)
            );
            let bin_root = repo_root.join(".build/intermediates/csharp/Resonate.Hotfix/bin");
            let assembly = find_file(&bin_root, "Resonate.Hotfix.dll")
                .expect("hotfix assembly was not produced");
            Some(assembly)
        })
        .as_ref()
}

#[test]
fn discovers_hostfxr_and_reports_missing_runtime_config() {
    let hostfxr = discover_hostfxr().expect("dotnet hostfxr should be discoverable");
    assert!(hostfxr.is_file(), "missing {}", hostfxr.display());
    #[cfg(windows)]
    assert_eq!(hostfxr.file_name().unwrap(), "hostfxr.dll");

    let missing = PathBuf::from("definitely-missing-resonate.runtimeconfig.json");
    let error = CoreClrHost::initialize(&missing).unwrap_err();
    assert!(matches!(error, ClrError::RuntimeConfigNotFound { .. }));
}

#[test]
fn host_loads_game_assembly_and_calls_scalar_export() {
    let Some(sample) = shared_host() else {
        return;
    };
    let host = &sample.host;
    let assembly = &sample.assembly;
    let add: extern "C" fn(i32, i32) -> i32 = unsafe {
        host.bind_unmanaged(assembly, TYPE_NAME, "ResonateAdd")
            .expect("failed to bind ResonateAdd")
    };
    assert_eq!(add(20, 22), 42);
    let version: extern "C" fn() -> i32 = unsafe {
        host.bind_unmanaged(assembly, TYPE_NAME, "ResonateGameAssemblyVersion")
            .expect("failed to bind ResonateGameAssemblyVersion")
    };
    assert_eq!(version(), 1);

    let error = unsafe {
        host.bind_unmanaged::<extern "C" fn()>(assembly, TYPE_NAME, "ResonateMissingMethod")
            .unwrap_err()
    };
    assert!(matches!(error, ClrError::FunctionLoadFailed { .. }));
}

#[test]
fn borrowed_component_view_and_managed_exception_boundary() {
    let Some(sample) = shared_host() else {
        return;
    };
    let host = &sample.host;
    let assembly = &sample.assembly;
    let increment: extern "C" fn(*const EntityHandle, i32, *mut i32, i32, *mut i32) -> i32 = unsafe {
        host.bind_unmanaged(assembly, TYPE_NAME, "ResonateIncrementHealth")
            .expect("failed to bind ResonateIncrementHealth")
    };
    let entities = [
        EntityHandle::new(1, 1),
        EntityHandle::new(2, 1),
        EntityHandle::new(3, 2),
    ];
    let mut health = [10i32, 20, 30];
    let mut count = -1i32;
    let status = increment(
        entities.as_ptr(),
        entities.len() as i32,
        health.as_mut_ptr(),
        std::mem::size_of::<i32>() as i32,
        &mut count,
    );
    assert_eq!(status, 0);
    assert_eq!(health, [11, 21, 31]);
    assert_eq!(count, 3);

    let mut invalid_entities = [EntityHandle::new(1, 1), EntityHandle::INVALID];
    let mut invalid_health = [5i32, 6];
    let mut invalid_count = -1i32;
    let status = increment(
        invalid_entities.as_mut_ptr(),
        invalid_entities.len() as i32,
        invalid_health.as_mut_ptr(),
        std::mem::size_of::<i32>() as i32,
        &mut invalid_count,
    );
    assert_eq!(status, STATUS_INVALID_ENTITY);
    assert_eq!(invalid_health, [5, 6]);
    assert_eq!(invalid_count, -1);

    let safe_divide: extern "C" fn(i32, i32, *mut i32) -> i32 = unsafe {
        host.bind_unmanaged(assembly, TYPE_NAME, "ResonateSafeDivide")
            .expect("failed to bind ResonateSafeDivide")
    };
    let mut result = -99i32;
    assert_eq!(safe_divide(10, 2, &mut result), 0);
    assert_eq!(result, 5);
    result = -77;
    assert_eq!(safe_divide(10, 0, &mut result), -3);
    assert_eq!(result, -77);
}

#[test]
fn bundled_discovery_searches_app_local_candidates_and_versions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let library_name = resonate_platform::native_library_filename("hostfxr");
    let runtime_config = root.join("app.runtimeconfig.json");
    let config = CoreClrHostConfig::bundled(&runtime_config, root);

    let error = config.resolve_hostfxr().unwrap_err();
    assert!(matches!(error, ClrError::HostFxrNotFound { .. }));
    if let ClrError::HostFxrNotFound { searched } = error {
        assert!(searched.contains(&root.join(&library_name).display().to_string()));
    }

    let runtime_candidate = root.join("runtime").join(&library_name);
    std::fs::create_dir_all(root.join("runtime")).unwrap();
    std::fs::write(&runtime_candidate, b"placeholder").unwrap();
    let (resolved, source) = config.resolve_hostfxr().unwrap();
    assert_eq!(source, HostFxrSource::Bundled);
    assert_eq!(resolved, runtime_candidate);

    let direct_candidate = root.join(&library_name);
    std::fs::write(&direct_candidate, b"placeholder").unwrap();
    let (resolved, source) = config.resolve_hostfxr().unwrap();
    assert_eq!(source, HostFxrSource::Bundled);
    assert_eq!(resolved, direct_candidate);

    let versioned_root = temp.path().join("versioned");
    let old = versioned_root
        .join("host")
        .join("fxr")
        .join("10.0.0")
        .join(&library_name);
    let new = versioned_root
        .join("host")
        .join("fxr")
        .join("11.0.1")
        .join(&library_name);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::write(&old, b"old").unwrap();
    std::fs::write(&new, b"new").unwrap();
    let versioned = CoreClrHostConfig::bundled(&runtime_config, &versioned_root);
    let (resolved, source) = versioned.resolve_hostfxr().unwrap();
    assert_eq!(source, HostFxrSource::Bundled);
    assert_eq!(resolved, new);
}

#[test]
fn bundled_configuration_does_not_fall_back_to_installed_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let runtime_config = temp.path().join("app.runtimeconfig.json");
    let config = CoreClrHostConfig::bundled(&runtime_config, temp.path());
    let error = config.resolve_hostfxr().unwrap_err();
    assert!(matches!(error, ClrError::HostFxrNotFound { .. }));

    let config = config.with_installed_fallback(true);
    let (resolved, source) = config
        .resolve_hostfxr()
        .expect("installed fallback should resolve");
    assert_eq!(source, HostFxrSource::Installed);
    assert!(resolved.is_file());
}

#[test]
fn managed_system_bridge_passes_borrowed_columns_and_converts_exceptions() {
    let Some(sample) = shared_host() else {
        return;
    };
    let host = &sample.host;
    let assembly = &sample.assembly;
    let invoke: ManagedSystemEntry = unsafe {
        host.bind_unmanaged(
            assembly,
            "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
            "ResonateInvokeSystem",
        )
        .expect("failed to bind ResonateInvokeSystem")
    };
    assert_eq!(unsafe { invoke(std::ptr::null()) }, STATUS_INVALID_ARGUMENT);

    let entities = [
        EntityHandle::new(1, 1),
        EntityHandle::new(2, 1),
        EntityHandle::new(3, 2),
    ];
    let mut rows = [[10i32, 111i32], [20, 222], [30, 333]];
    let columns = [ComponentColumnView {
        type_id: 0x1234,
        data: rows.as_mut_ptr().cast(),
        stride: std::mem::size_of::<[i32; 2]>() as u32,
        element_size: std::mem::size_of::<i32>() as u32,
    }];
    let mut invocation = ManagedSystemInvocation {
        abi_version: ABI_VERSION,
        phase: 1,
        column_count: 1,
        entity_count: entities.len() as u32,
        system_id: 1,
        frame_number: 7,
        tick_id: 3,
        entities: entities.as_ptr(),
        columns: columns.as_ptr(),
        commands: std::ptr::null(),
        events: std::ptr::null(),
    };
    assert_eq!(invocation.validate(), Ok(()));
    assert_eq!(unsafe { invoke(&invocation) }, STATUS_OK);
    assert_eq!(rows, [[11, 111], [21, 222], [31, 333]]);

    let invalid_entities = [EntityHandle::new(1, 1), EntityHandle::INVALID];
    rows = [[5, 50], [6, 60], [7, 70]];
    invocation.entities = invalid_entities.as_ptr();
    invocation.entity_count = invalid_entities.len() as u32;
    assert_eq!(unsafe { invoke(&invocation) }, STATUS_INVALID_ENTITY);
    assert_eq!(rows, [[5, 50], [6, 60], [7, 70]]);

    invocation.entities = entities.as_ptr();
    invocation.entity_count = entities.len() as u32;
    invocation.system_id = 2;
    assert_eq!(unsafe { invoke(&invocation) }, STATUS_MANAGED_EXCEPTION);

    invocation.system_id = 99;
    assert_eq!(unsafe { invoke(&invocation) }, STATUS_UNKNOWN_SYSTEM);

    invocation.abi_version = ABI_VERSION + 1;
    assert_eq!(invocation.validate(), Err(STATUS_UNSUPPORTED_VERSION));
    assert_eq!(unsafe { invoke(&invocation) }, STATUS_UNSUPPORTED_VERSION);
}

#[test]
fn managed_system_dispatcher_runs_csharp_over_ecs_blocks() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [10i32, 20] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    let entities = committed.spawned;

    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.health", Phase::FixedUpdate).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            1,
            invoke,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session
        .run_frame(Duration::from_millis(25), None, None)
        .unwrap();
    assert_eq!(report.ticks.len(), 2);
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    for (entity, expected) in entities.iter().zip([12i32, 22]) {
        let bytes = session.world().component_bytes(*entity, health_id).unwrap();
        assert_eq!(i32::from_ne_bytes(bytes.try_into().unwrap()), expected);
    }

    let throwing = SystemSpec::new("managed.throwing", Phase::Update).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            throwing,
            QueryFilter::new().with(health_id),
            vec![health_id],
            2,
            invoke,
        )
        .unwrap();
    let _ = session.run_frame(Duration::ZERO, None, None).unwrap();
    let errors = dispatcher.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].system_id, 2);
    assert_eq!(errors[0].status, -3);
}

#[test]
fn managed_command_writer_applies_set_and_despawn_commands_at_commit() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [5i32, 6] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    let entities = committed.spawned;

    let dispatcher = ManagedSystemDispatcher::new();
    let set_health = SystemSpec::new("managed.set_health", Phase::FixedUpdate).writes(health_id);
    dispatcher
        .register(
            &mut world,
            set_health,
            QueryFilter::new().with(health_id),
            vec![health_id],
            4,
            invoke,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session
        .run_frame(Duration::from_millis(10), None, None)
        .unwrap();
    assert!(report.command_errors.is_empty());
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    for (entity, expected) in entities.iter().zip([77i32, 77]) {
        let bytes = session.world().component_bytes(*entity, health_id).unwrap();
        assert_eq!(i32::from_ne_bytes(bytes.try_into().unwrap()), expected);
    }

    let despawn = SystemSpec::new("managed.despawn", Phase::LateUpdate).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            despawn,
            QueryFilter::new().with(health_id),
            Vec::new(),
            3,
            invoke,
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.command_errors.is_empty());
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(session.world().entity_count(), 0);
    assert_eq!(report.changes.removed_entities.len(), 2);
    for entity in entities {
        assert!(!session.world().is_alive(entity));
    }
}

#[test]
fn managed_event_writer_publishes_to_session_bus_at_commit() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    const PING_EVENT_ID: u64 = 0xA11CE;
    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [1i32, 2] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());

    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.ManagedPing".to_string(),
            layout_hash: "hash-ManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.publish", Phase::FixedUpdate).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            5,
            invoke,
        )
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(10), None, None)
        .unwrap();
    assert!(report.system_errors.is_empty());
    assert!(report.command_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert!(report.events_committed >= 1);
    let events: Vec<_> = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PING_EVENT_ID)
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].producer, 5);
    assert_eq!(events[1].producer, 5);
    assert_eq!(
        i32::from_ne_bytes(events[0].payload.as_ref().try_into().unwrap()),
        0
    );
    assert_eq!(
        i32::from_ne_bytes(events[1].payload.as_ref().try_into().unwrap()),
        1
    );
}

#[test]
fn managed_command_writer_spawns_entities_with_placeholder_components() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [1i32, 2] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());

    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.spawn_health", Phase::FixedUpdate).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            6,
            invoke,
        )
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(10), None, None)
        .unwrap();
    assert!(report.system_errors.is_empty());
    assert!(report.command_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(session.world().entity_count(), 4);
    assert_eq!(report.changes.added_entities.len(), 2);
    let values: Vec<i32> = report
        .changes
        .added_entities
        .iter()
        .map(|entity| {
            let bytes = session.world().component_bytes(*entity, health_id).unwrap();
            i32::from_ne_bytes(bytes.try_into().unwrap())
        })
        .collect();
    assert_eq!(values, vec![11, 12]);
}

#[test]
fn managed_event_writer_feeds_same_phase_native_consumer() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    const PING_EVENT_ID: u64 = 0xA11CE;
    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [1i32, 2] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());

    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.ManagedPhasePing".to_string(),
            layout_hash: "hash-ManagedPhasePing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let observed = Arc::new(Mutex::new(Vec::<i32>::new()));
    let consumer_observed = Arc::clone(&observed);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("native.same_phase.consumer", Phase::FixedUpdate)
                .consumes(PING_EVENT_ID),
            move |ctx| {
                let events = ctx.extension::<PhaseEvents>().unwrap();
                let records = events.consume(ctx, PING_EVENT_ID).unwrap();
                let mut guard = consumer_observed.lock();
                for record in records {
                    guard.push(i32::from_ne_bytes(
                        record.payload.as_ref().try_into().unwrap(),
                    ));
                }
            },
        )
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.same_phase.publisher", Phase::FixedUpdate)
        .emits(PING_EVENT_ID)
        .reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            5,
            invoke,
        )
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(10), None, None)
        .unwrap();
    assert!(report.system_errors.is_empty());
    assert!(report.command_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(observed.lock().as_slice(), &[0, 1]);
    let drained: Vec<_> = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PING_EVENT_ID)
        .collect();
    assert!(drained.is_empty());
}

#[test]
fn managed_update_unit_dispatch_slot_switches_between_baseline_and_override() {
    let Some(sample) = shared_host() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    let use_override: extern "C" fn(u64) -> i32 = unsafe {
        sample
            .host
            .bind_unmanaged(&sample.assembly, TYPE_NAME, "ResonateUseHealthOverride")
            .expect("failed to bind ResonateUseHealthOverride")
    };
    let clear_override: extern "C" fn(u64) -> i32 = unsafe {
        sample
            .host
            .bind_unmanaged(&sample.assembly, TYPE_NAME, "ResonateClearHealthOverride")
            .expect("failed to bind ResonateClearHealthOverride")
    };

    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [10i32, 20] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    let entities = committed.spawned;

    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.health.unit", Phase::Update).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            101,
            invoke,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let values = |session: &Session| -> Vec<i32> {
        entities
            .iter()
            .map(|entity| {
                let bytes = session.world().component_bytes(*entity, health_id).unwrap();
                i32::from_ne_bytes(bytes.try_into().unwrap())
            })
            .collect()
    };

    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![11, 21]);

    assert_eq!(use_override(101), 0);
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![111, 121]);

    assert_eq!(clear_override(101), 0);
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![112, 122]);
}

#[test]
fn collectible_update_unit_assembly_loads_swaps_and_unloads_through_callback_gate() {
    let Some(sample) = shared_host() else {
        return;
    };
    let Some(hotfix) = shared_hotfix_assembly() else {
        return;
    };
    let invoke: ManagedSystemEntry = unsafe {
        sample
            .host
            .bind_unmanaged(
                &sample.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    type LoadUpdateUnitFn = unsafe extern "C" fn(*const u8, i32, u64, *const u8, i32) -> i32;
    let load_unit: LoadUpdateUnitFn = unsafe {
        sample
            .host
            .bind_unmanaged(&sample.assembly, TYPE_NAME, "ResonateLoadUpdateUnit")
            .expect("failed to bind ResonateLoadUpdateUnit")
    };
    let unload_unit: extern "C" fn(u64) -> i32 = unsafe {
        sample
            .host
            .bind_unmanaged(&sample.assembly, TYPE_NAME, "ResonateUnloadUpdateUnit")
            .expect("failed to bind ResonateUnloadUpdateUnit")
    };

    let health_id = stable_type_id("test.Health");
    let health = ComponentType {
        type_id: health_id,
        qualified_name: "test.Health".to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    };
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [10i32, 20] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    let entities = committed.spawned;

    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.hotfix.unit", Phase::Update).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            102,
            invoke,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let values = |session: &Session| -> Vec<i32> {
        entities
            .iter()
            .map(|entity| {
                let bytes = session.world().component_bytes(*entity, health_id).unwrap();
                i32::from_ne_bytes(bytes.try_into().unwrap())
            })
            .collect()
    };

    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![11, 21]);

    let path = hotfix.to_str().expect("hotfix path is valid UTF-8");
    let path_bytes = path.as_bytes();
    let gate = dispatcher.gate();

    let assembly_bytes = std::fs::read(hotfix).unwrap();
    let sha = blake3::hash(&assembly_bytes).to_hex().to_string();
    let manifest_dir = tempfile::tempdir().unwrap();
    let manifest_path = manifest_dir.path().join("hotfix.manifest.json");
    let assembly_name = hotfix.file_name().unwrap().to_str().unwrap();
    let write_manifest =
        |base_build_id: &str, platform: &str, abi_version: u32, hash: &str, unit_id: u64| {
            let manifest = serde_json::json!({
                "base_build_id": base_build_id,
                "contract_abi_version": abi_version,
                "target_platform": platform,
                "assembly": assembly_name,
                "assembly_blake3": hash,
                "units": [{
                    "unit_id": unit_id,
                    "type_name": "Resonate.Hotfix.HealthHotfixUnit"
                }]
            });
            std::fs::write(
                &manifest_path,
                serde_json::to_string_pretty(&manifest).unwrap(),
            )
            .unwrap();
        };
    let verifier = UpdateUnitManifestVerifier {
        base_build_id: "resonate.sample.base.1",
        contract_abi_version: 1,
        target_platform: Some("test-platform"),
        unit_id: 102,
        type_name: None,
    };

    write_manifest("resonate.sample.base.1", "any", 1, &sha, 102);
    let verified = verify_update_unit_manifest(&manifest_path, hotfix, &verifier).unwrap();
    assert_eq!(verified.unit_id, 102);
    assert_eq!(verified.type_name, "Resonate.Hotfix.HealthHotfixUnit");
    assert_eq!(verified.assembly_blake3, sha);
    assert_eq!(verified.base_build_id, "resonate.sample.base.1");

    let verified_path = verified.assembly_path.to_str().unwrap();
    let verified_path_bytes = verified_path.as_bytes();
    let type_name_bytes = verified.type_name.as_bytes();
    let status = gate.quiesce(|| unsafe {
        load_unit(
            verified_path_bytes.as_ptr(),
            verified_path_bytes.len() as i32,
            102,
            type_name_bytes.as_ptr(),
            type_name_bytes.len() as i32,
        )
    });
    assert_eq!(status, 0);
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![1011, 1021]);

    write_manifest("other.base", "any", 1, &sha, 102);
    assert!(matches!(
        verify_update_unit_manifest(&manifest_path, hotfix, &verifier),
        Err(ClrError::UpdateManifestMismatch {
            field: "base_build_id",
            ..
        })
    ));
    write_manifest("resonate.sample.base.1", "other-platform", 1, &sha, 102);
    assert!(matches!(
        verify_update_unit_manifest(&manifest_path, hotfix, &verifier),
        Err(ClrError::UpdateManifestMismatch {
            field: "target_platform",
            ..
        })
    ));
    let mut tampered = sha.clone();
    tampered.replace_range(0..1, if tampered.starts_with('0') { "1" } else { "0" });
    write_manifest("resonate.sample.base.1", "any", 1, &tampered, 102);
    assert!(matches!(
        verify_update_unit_manifest(&manifest_path, hotfix, &verifier),
        Err(ClrError::UpdateAssemblyHashMismatch { .. })
    ));
    write_manifest("resonate.sample.base.1", "any", 1, &sha, 999);
    assert!(matches!(
        verify_update_unit_manifest(&manifest_path, hotfix, &verifier),
        Err(ClrError::UpdateManifestInvalid { .. })
    ));

    let bad_type = b"Resonate.Hotfix.MissingType";
    let status = gate.quiesce(|| unsafe {
        load_unit(
            path_bytes.as_ptr(),
            path_bytes.len() as i32,
            102,
            bad_type.as_ptr(),
            bad_type.len() as i32,
        )
    });
    assert_ne!(status, 0);
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![2011, 2021]);

    let status = gate.quiesce(|| unload_unit(102));
    assert_eq!(status, 0);
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(values(&session), vec![2012, 2022]);
}
