use std::path::{Path, PathBuf};
use std::sync::Arc;

use resonate_assets::{
    AssetCache, AssetCatalog, AssetChangeKind, AssetError, AssetFormatRegistry, AssetId,
    AssetKindRegistry, AssetRecord, AssetService, BuilderCookConfig, CatalogFile, ChunkStore,
    ContentHash, ContentVolume, CookOutput, HotReloadSession, ManifestIndex, MemoryVolume,
    SourceChangeBatch, SourceTracker,
};

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn record(id: u64, kind: &str, bytes: &[u8]) -> (AssetRecord, ContentHash) {
    let hash = ContentHash::hash(bytes);
    (
        AssetRecord {
            id: AssetId(id),
            kind: kind.to_string(),
            format: kind.to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        hash,
    )
}

fn volume_with(entries: &[(&[u8], ContentHash)]) -> MemoryVolume {
    let mut volume = MemoryVolume::new();
    for (bytes, hash) in entries {
        volume
            .insert(ChunkStore::locator_for(hash), bytes.to_vec())
            .unwrap();
    }
    volume
}

#[test]
fn source_tracker_reports_added_modified_and_removed_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let shaders = root.join("assets/engine/shaders");
    std::fs::create_dir_all(&shaders).unwrap();
    let a = shaders.join("a.slang");
    let b = shaders.join("b.slang");
    write(&a, "float4 a() { return 0; }");
    write(&b, "float4 b() { return 1; }");

    let mut tracker = SourceTracker::new([root.join("assets")]);
    tracker.prime().unwrap();
    assert_eq!(tracker.snapshot_count(), 2);
    assert!(tracker.poll().unwrap().is_empty());

    write(&a, "float4 a() { return 123; }");
    std::fs::remove_file(&b).unwrap();
    let c = shaders.join("c.slang");
    write(&c, "float4 c() { return 0; }");
    let batch = tracker.poll().unwrap();
    assert_eq!(batch.added, vec![c.clone()]);
    assert_eq!(batch.modified, vec![a.clone()]);
    assert_eq!(batch.removed, vec![b.clone()]);
    assert_eq!(batch.len(), 3);
    assert!(batch.contains(&a));
    assert!(batch.contains(&b));
    assert!(batch.contains(&c));
    assert!(!batch.contains(&shaders.join("missing.slang")));
    assert_eq!(tracker.snapshot_count(), 2);
    assert!(tracker.poll().unwrap().is_empty());
}

#[test]
fn manifest_index_plans_jobs_and_builder_command() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let engine_dir = root.join("assets").join("engine");
    let preview_dir = root.join("assets").join("samples").join("preview");
    std::fs::create_dir_all(&engine_dir).unwrap();
    std::fs::create_dir_all(&preview_dir).unwrap();
    let engine_manifest = engine_dir.join("engine.assets.json");
    let preview_manifest = preview_dir.join("preview.assets.json");
    write(
        &engine_manifest,
        r#"{
            "schema": 1,
            "jobs": [
                {"id": "engine.shader.a.vs", "type": "shader", "source": "assets/engine/shaders/a.slang", "stage": "vertex"},
                {"id": "engine.shader.a.fs", "type": "shader", "source": "assets/engine/shaders/a.slang", "stage": "fragment"},
                {"id": "engine.material.m", "type": "material", "source": "assets/engine/materials/m.rmat"}
            ]
        }"#,
    );
    write(
        &preview_manifest,
        r#"{
            "schema": 1,
            "jobs": [
                {"id": "preview.mesh", "type": "mesh", "source": "assets/samples/preview/mesh.mesh.json"}
            ]
        }"#,
    );
    let index = ManifestIndex::discover(root).unwrap();
    assert_eq!(index.manifests().len(), 2);
    assert_eq!(index.manifests()[0].catalog, "engine.rscat");
    assert_eq!(index.manifests()[0].path, engine_manifest);
    assert_eq!(index.manifests()[0].jobs.len(), 3);
    assert!(index.manifest_for_catalog("preview.rscat").is_some());
    assert!(index.manifest_for_catalog("missing.rscat").is_none());

    let shader_a = root
        .join("assets")
        .join("engine")
        .join("shaders")
        .join("a.slang");
    let material = root
        .join("assets")
        .join("engine")
        .join("materials")
        .join("m.rmat");
    let mesh = root
        .join("assets")
        .join("samples")
        .join("preview")
        .join("mesh.mesh.json");
    let unrelated = root.join("assets").join("notes.txt");

    let plan = index.plan(&SourceChangeBatch {
        modified: vec![shader_a.clone(), unrelated.clone()],
        ..Default::default()
    });
    assert_eq!(plan.manifests, vec![engine_manifest.clone()]);
    assert_eq!(plan.catalogs, vec!["engine.rscat".to_string()]);
    assert_eq!(plan.jobs, vec!["engine.shader.a.vs", "engine.shader.a.fs"]);
    assert_eq!(plan.unmatched_sources, vec![unrelated]);

    let removed_plan = index.plan(&SourceChangeBatch {
        removed: vec![material],
        ..Default::default()
    });
    assert_eq!(removed_plan.catalogs, vec!["engine.rscat".to_string()]);
    assert_eq!(removed_plan.jobs, vec!["engine.material.m"]);

    let manifest_plan = index.plan(&SourceChangeBatch {
        modified: vec![preview_manifest.clone()],
        ..Default::default()
    });
    assert_eq!(manifest_plan.manifests, vec![preview_manifest]);
    assert_eq!(manifest_plan.catalogs, vec!["preview.rscat".to_string()]);
    assert_eq!(manifest_plan.jobs, vec!["preview.mesh"]);

    let mesh_plan = index.plan(&SourceChangeBatch {
        added: vec![mesh.clone()],
        ..Default::default()
    });
    assert_eq!(mesh_plan.jobs, vec!["preview.mesh"]);

    let content_dir = root.join(".build").join("cooked").join("content");
    let cache_dir = root.join(".build").join("cache");
    let worker = root.join("target").join("debug").join("resonate-cook");
    let config = BuilderCookConfig::new(root)
        .with_content_dir(&content_dir)
        .with_cache_dir(&cache_dir)
        .with_worker(&worker)
        .with_no_cache(true);
    let invocation = config.command(&plan);
    assert_eq!(invocation.program, "dotnet");
    assert_eq!(invocation.working_dir, Some(root.to_path_buf()));
    assert_eq!(
        &invocation.args[..7],
        [
            "run",
            "--project",
            root.join("src")
                .join("tools")
                .join("builder")
                .to_str()
                .unwrap(),
            "--",
            "assets",
            "cook-all",
            "--project"
        ]
    );
    assert_eq!(invocation.args[7], root.display().to_string());
    let manifest_flag = invocation
        .args
        .iter()
        .position(|arg| arg == "--manifest")
        .unwrap();
    assert_eq!(
        invocation.args[manifest_flag + 1],
        engine_manifest.to_str().unwrap()
    );
    assert!(
        invocation
            .args
            .windows(2)
            .any(|pair| pair[0] == "--content-dir" && pair[1] == content_dir.to_str().unwrap())
    );
    assert!(
        invocation
            .args
            .windows(2)
            .any(|pair| pair[0] == "--cache-dir" && pair[1] == cache_dir.to_str().unwrap())
    );
    assert!(
        invocation
            .args
            .windows(2)
            .any(|pair| pair[0] == "--worker" && pair[1] == worker.to_str().unwrap())
    );
    assert_eq!(
        invocation.args.last().map(String::as_str),
        Some("--no-cache")
    );

    // Invalid manifest schemas are rejected.
    let bad_dir = root.join("assets").join("bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    write(
        &bad_dir.join("bad.assets.json"),
        r#"{"schema": 2, "jobs": []}"#,
    );
    assert!(matches!(
        ManifestIndex::discover(root),
        Err(AssetError::InvalidManifest(_))
    ));
}

#[test]
fn hot_reload_session_polls_cooks_and_reloads_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let engine_dir = root.join("assets/engine");
    std::fs::create_dir_all(engine_dir.join("shaders")).unwrap();
    let source_a = engine_dir.join("shaders/a.slang");
    write(&source_a, "float4 a() { return 0; }");
    let manifest_path = engine_dir.join("engine.assets.json");
    write(
        &manifest_path,
        r#"{"schema":1,"jobs":[{"id":"engine.shader.a.vs","type":"shader","source":"assets/engine/shaders/a.slang"}]}"#,
    );

    let content_dir = root.join(".build/cooked/content");
    std::fs::create_dir_all(&content_dir).unwrap();

    let (b1, b1_hash) = record(2, "test.kind", b"beta");
    let (b2, b2_hash) = record(2, "test.kind", b"beta-v2");
    let (d2, d2_hash) = record(4, "test.kind", b"delta");
    let volume: Arc<dyn ContentVolume> = Arc::new(volume_with(&[
        (b"beta", b1_hash),
        (b"beta-v2", b2_hash),
        (b"delta", d2_hash),
    ]));
    let mut first = AssetCatalog::new(1);
    first.insert(b1);
    CatalogFile::from_catalog(&first)
        .write_to_path(content_dir.join("engine.rscat"))
        .unwrap();
    let mut second = AssetCatalog::new(2);
    second.insert(b2);
    second.insert(d2);
    let catalog_2_file = CatalogFile::from_catalog(&second);
    let mut service = AssetService::new(AssetKindRegistry::new(), AssetFormatRegistry::new());
    let mount = service.mount(volume, first, 0).unwrap();
    let cache = AssetCache::new(1024);

    let mut session = HotReloadSession::new(
        root,
        &content_dir,
        vec![("engine.rscat".to_string(), mount)],
        vec![PathBuf::from("assets")],
    )
    .unwrap();
    session.prime().unwrap();
    assert!(
        session
            .step(&mut service, Some(&cache), |_, _| panic!(
                "cook must not run without changes"
            ))
            .unwrap()
            .is_none()
    );

    write(&source_a, "float4 a() { return 42; }");
    let mut invocation_seen = None;
    let step = session
        .step(&mut service, Some(&cache), |plan, invocation| {
            assert_eq!(plan.jobs, vec!["engine.shader.a.vs"]);
            assert_eq!(plan.catalogs, vec!["engine.rscat"]);
            assert_eq!(invocation.program, "dotnet");
            invocation_seen = Some(invocation.clone());
            catalog_2_file
                .write_to_path(content_dir.join("engine.rscat"))
                .unwrap();
            Ok(CookOutput {
                stdout: "cooked".to_string(),
                stderr: String::new(),
            })
        })
        .unwrap()
        .unwrap();
    assert!(invocation_seen.is_some());
    assert_eq!(step.output.stdout, "cooked");
    assert_eq!(step.reloads.len(), 1);
    let reload = &step.reloads[0];
    assert_eq!(reload.catalog, "engine.rscat");
    assert_eq!(reload.path, content_dir.join("engine.rscat"));
    assert_eq!(reload.revision.previous_generation, 1);
    assert_eq!(reload.revision.new_generation, 2);
    assert_eq!(
        reload.revision.change_for(AssetId(2)),
        Some(AssetChangeKind::Updated)
    );
    assert_eq!(
        reload.revision.change_for(AssetId(4)),
        Some(AssetChangeKind::Added)
    );
    assert_eq!(service.latest_revision(mount), Some(&reload.revision));
    assert_eq!(service.load_raw(AssetId(2)).unwrap().bytes, b"beta-v2");
    assert_eq!(service.load_raw(AssetId(4)).unwrap().bytes, b"delta");

    assert!(
        session
            .step(&mut service, Some(&cache), |_, _| panic!(
                "cook must not run without changes"
            ))
            .unwrap()
            .is_none()
    );

    // A failed cook keeps the plan pending and retries without another edit.
    write(&source_a, "float4 a() { return 7; }");
    let mut third = AssetCatalog::new(3);
    third.insert(record(2, "test.kind", b"beta-v2").0);
    third.insert(record(4, "test.kind", b"delta").0);
    let catalog_3_file = CatalogFile::from_catalog(&third);
    let error = session
        .step(&mut service, Some(&cache), |_, _| {
            Err(AssetError::CookFailed("boom".to_string()))
        })
        .unwrap_err();
    assert!(matches!(error, AssetError::CookFailed(_)));

    let retried = session
        .step(&mut service, Some(&cache), |plan, _| {
            assert_eq!(plan.jobs, vec!["engine.shader.a.vs"]);
            catalog_3_file
                .write_to_path(content_dir.join("engine.rscat"))
                .unwrap();
            Ok(CookOutput::default())
        })
        .unwrap()
        .unwrap();
    assert_eq!(retried.reloads.len(), 1);
    assert_eq!(retried.reloads[0].revision.previous_generation, 2);
    assert_eq!(retried.reloads[0].revision.new_generation, 3);
    assert!(retried.reloads[0].revision.is_empty());
    assert_eq!(
        service
            .latest_revision(mount)
            .map(|revision| revision.new_generation),
        Some(3)
    );
}
