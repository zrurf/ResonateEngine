use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use resonate_abi::ManagedSystemEntry;
use resonate_assets::{
    AssetCatalog, AssetId, AssetRecord, ChunkStore, ContentHash, ContentStore, RawVolume,
};
use resonate_clr::CoreClrHost;
use resonate_diagnostics::Diagnostics;
use resonate_ecs::{CommandBuffer, ComponentValue, Phase, QueryFilter, SystemSpec, World};
use resonate_events::EventType;
use resonate_runtime::{ManagedSystemDispatcher, PhaseEvents, Session};
use resonate_scene::Scene;
use resonate_schemas::{ComponentType, TypeLayout, stable_type_id};

const TEST_PING_EVENT_ID: u64 = 0xA11CE;

struct SmokeHost {
    host: CoreClrHost,
    assembly: PathBuf,
}

fn find_file(directory: &Path, file_name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(directory).ok()?.flatten() {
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

fn shared_host() -> Option<&'static SmokeHost> {
    static HOST: OnceLock<Option<SmokeHost>> = OnceLock::new();
    HOST.get_or_init(|| {
        if Command::new("dotnet").arg("--version").output().is_err() {
            eprintln!("skipping joint smoke test: dotnet SDK not found");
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
        let host = CoreClrHost::initialize(&runtime_config).expect("CoreCLR initialization failed");
        Some(SmokeHost { host, assembly })
    })
    .as_ref()
}

fn health_component() -> ComponentType {
    let qualified = "smoke.Health";
    ComponentType {
        type_id: stable_type_id(qualified),
        qualified_name: qualified.to_string(),
        module: "smoke".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    }
}

#[test]
fn joint_smoke_assets_scene_ecs_events_diagnostics_managed_clr() {
    let Some(smoke_host) = shared_host() else {
        return;
    };

    // 1. Content-addressed asset read: scene XML is stored as a verified chunk
    // on a raw directory volume and loaded back through the ChunkStore.
    let scene_xml = r#"<scene>
  <node key="root" type="Environment">
    <node key="sun" type="DirectionalLight"/>
    <node key="crate" type="Prop"/>
  </node>
</scene>"#;
    let hash = ContentHash::hash(scene_xml.as_bytes());
    let directory = tempfile::tempdir().unwrap();
    let locator = ChunkStore::locator_for(&hash);
    let chunk_path = directory.path().join(&locator);
    std::fs::create_dir_all(chunk_path.parent().unwrap()).unwrap();
    std::fs::write(&chunk_path, scene_xml.as_bytes()).unwrap();
    let volume = Arc::new(RawVolume::new(directory.path()));
    assert!(ChunkStore::new(volume.clone()).contains(&hash).unwrap());
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(1),
        kind: "scene.document".to_string(),
        format: "scene.document".to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: scene_xml.len() as u64,
        dependencies: Vec::new(),
    });
    let mut store = ContentStore::new();
    store.mount(volume, Arc::new(catalog), 0).unwrap();
    let handle = store.allocate_handle(AssetId(1)).unwrap();
    assert_eq!(store.resolve_handle(handle), Some(AssetId(1)));
    let loaded_asset = store.load_asset(AssetId(1)).unwrap();
    assert_eq!(loaded_asset.bytes.len(), scene_xml.len());
    assert_eq!(store.release_handle(handle), Some(AssetId(1)));
    let loaded_xml = String::from_utf8(loaded_asset.bytes).unwrap();

    // 2. ECS world + scene document hierarchy + gameplay components.
    let health = health_component();
    let health_id = health.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut scene = Scene::new(&mut world).unwrap();
    let scene_commit = scene
        .load_xml(&mut world, "smoke.rscene", &loaded_xml)
        .unwrap();
    assert_eq!(scene_commit.entities.len(), 3);
    let scene_root = scene
        .entity_for_key(scene_commit.document_id, "root")
        .unwrap();
    assert_eq!(scene.children(&world, scene_root).len(), 2);

    let mut spawn = CommandBuffer::new();
    for value in [10i32, 20] {
        spawn.spawn([ComponentValue::new(health_id, value.to_ne_bytes().to_vec())]);
    }
    let spawn_result = world.commit_one(&mut spawn);
    assert!(spawn_result.errors.is_empty());
    let health_entities = spawn_result.spawned;
    assert_eq!(health_entities.len(), 2);

    // 3. Session, diagnostics, managed systems, same-phase events, and a
    // native consumer all share the same World and frame loop.
    let diagnostics = Diagnostics::with_capacity(1024);
    let mut session = Session::new(world, Duration::from_millis(16))
        .unwrap()
        .with_diagnostics(diagnostics.clone());
    session
        .events()
        .register_event_type(EventType {
            type_id: TEST_PING_EVENT_ID,
            name: "smoke.ManagedPing".to_string(),
            layout_hash: "hash-ManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();

    let invoke: ManagedSystemEntry = unsafe {
        smoke_host
            .host
            .bind_unmanaged(
                &smoke_host.assembly,
                "Resonate.GameAssembly.ManagedSystems, Resonate.GameAssembly",
                "ResonateInvokeSystem",
            )
            .expect("failed to bind ResonateInvokeSystem")
    };
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    dispatcher
        .register(
            session.world_mut(),
            SystemSpec::new("smoke.managed.health", Phase::Update).writes(health_id),
            QueryFilter::new().with(health_id),
            vec![health_id],
            1,
            invoke,
        )
        .unwrap();
    dispatcher
        .register(
            session.world_mut(),
            SystemSpec::new("smoke.managed.ping", Phase::Update)
                .reads(health_id)
                .emits(TEST_PING_EVENT_ID),
            QueryFilter::new().with(health_id),
            Vec::new(),
            5,
            invoke,
        )
        .unwrap();

    let consumed = Arc::new(Mutex::new(Vec::<i32>::new()));
    let consumed_in_system = Arc::clone(&consumed);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("smoke.native.consume", Phase::Update).consumes(TEST_PING_EVENT_ID),
            move |context| {
                let events = context
                    .extension::<PhaseEvents>()
                    .expect("PhaseEvents extension missing");
                let records = events
                    .consume(context, TEST_PING_EVENT_ID)
                    .expect("same-phase event consume failed");
                let mut guard = consumed_in_system.lock();
                for record in records {
                    let payload: [u8; 4] = record.payload.as_ref().try_into().unwrap();
                    guard.push(i32::from_ne_bytes(payload));
                }
            },
        )
        .unwrap();

    let mut last_report = None;
    for _ in 0..3 {
        let report = session.run_frame(Duration::ZERO, None, None).unwrap();
        assert!(
            report.system_errors.is_empty(),
            "{:?}",
            report.system_errors
        );
        assert!(
            report.command_errors.is_empty(),
            "{:?}",
            report.command_errors
        );
        last_report = Some(report);
    }
    let last_report = last_report.unwrap();
    assert!(dispatcher.errors().is_empty());

    // 4. Cross-module assertions.
    for (entity, expected) in health_entities.iter().zip([13i32, 23]) {
        let bytes = session.world().component_bytes(*entity, health_id).unwrap();
        assert_eq!(i32::from_ne_bytes(bytes.try_into().unwrap()), expected);
    }
    assert_eq!(scene.children(session.world(), scene_root).len(), 2);
    assert_eq!(*consumed.lock(), vec![0, 1, 0, 1, 0, 1]);

    let budget = last_report
        .frame_budget
        .expect("diagnostics frame budget missing");
    assert_eq!(budget.frame_number, 3);
    assert_eq!(budget.presentation_delta_ns, 0);
    let trace_events = diagnostics.events();
    assert!(trace_events.len() >= 20, "trace events: {trace_events:?}");
    let chrome_trace = diagnostics.export_chrome_trace();
    assert!(serde_json::from_str::<serde_json::Value>(&chrome_trace).is_ok());
    assert!(chrome_trace.contains("runtime.frame"));
    assert!(chrome_trace.contains("runtime.phase.Update"));
}
