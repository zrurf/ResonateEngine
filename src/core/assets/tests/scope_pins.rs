use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetDependency, AssetDependencyKind, AssetError, AssetId, AssetRecord,
    AssetScopeState, ChunkStore, ContentHash, ContentStore, MemoryVolume,
};
use resonate_task::{TaskRuntime, TaskRuntimeConfig};

fn add_chunk(volume: &mut MemoryVolume, payload: &[u8]) -> ContentHash {
    let hash = ContentHash::hash(payload);
    volume
        .insert(ChunkStore::locator_for(&hash), payload.to_vec())
        .unwrap();
    hash
}

fn record(
    id: u64,
    chunk: ContentHash,
    size_hint: u64,
    dependencies: Vec<AssetDependency>,
) -> AssetRecord {
    AssetRecord {
        id: AssetId(id),
        kind: "test.scope".to_string(),
        format: "test.scope".to_string(),
        format_version: 1,
        chunks: vec![chunk],
        size_hint,
        dependencies,
    }
}

#[test]
fn scope_loads_strong_closure_and_tracks_pins_and_references() {
    let mut volume = MemoryVolume::new();
    let alpha = add_chunk(&mut volume, b"alpha");
    let beta = add_chunk(&mut volume, b"beta");
    let gamma = add_chunk(&mut volume, b"gamma");
    let mut catalog = AssetCatalog::new(4);
    catalog.insert(record(
        1,
        alpha,
        5,
        vec![
            AssetDependency {
                asset_id: AssetId(2),
                kind: AssetDependencyKind::Strong,
            },
            AssetDependency {
                asset_id: AssetId(4),
                kind: AssetDependencyKind::Optional,
            },
            AssetDependency {
                asset_id: AssetId(5),
                kind: AssetDependencyKind::Weak,
            },
        ],
    ));
    catalog.insert(record(
        2,
        beta,
        4,
        vec![AssetDependency {
            asset_id: AssetId(3),
            kind: AssetDependencyKind::Strong,
        }],
    ));
    catalog.insert(record(3, gamma, 5, Vec::new()));
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    assert_eq!(
        store.resolve_closure(&[AssetId(1)]).unwrap(),
        vec![AssetId(1), AssetId(2), AssetId(3)]
    );

    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(2, 1));
    let scope = store
        .create_scope(&runtime, &[AssetId(1)])
        .expect("scope creation failed");
    assert_eq!(scope.state(), AssetScopeState::Loading);
    assert_eq!(scope.roots(), vec![AssetId(1)]);
    assert_eq!(scope.assets(), vec![AssetId(1), AssetId(2), AssetId(3)]);
    assert_eq!(store.scope_count(), 1);
    for id in [1, 2, 3] {
        assert_eq!(store.scope_ref_count(AssetId(id)), 1);
        assert!(store.is_referenced(AssetId(id)));
    }
    assert_eq!(store.scope_ref_count(AssetId(4)), 0);
    assert!(!store.is_referenced(AssetId(4)));

    assert_eq!(scope.wait(), AssetScopeState::Ready);
    assert!(scope.error().is_none());
    assert_eq!(
        scope.loaded_assets(),
        vec![AssetId(1), AssetId(2), AssetId(3)]
    );
    assert_eq!(
        scope.loaded_asset(AssetId(1)).unwrap().bytes,
        b"alpha".to_vec()
    );
    assert_eq!(
        scope.loaded_asset(AssetId(2)).unwrap().bytes,
        b"beta".to_vec()
    );
    assert_eq!(
        scope.loaded_asset(AssetId(3)).unwrap().bytes,
        b"gamma".to_vec()
    );
    assert!(scope.loaded_asset(AssetId(4)).is_none());
    assert!(!scope.cancel());

    assert_eq!(store.pin_asset(AssetId(1)).unwrap(), 1);
    assert_eq!(store.pin_asset(AssetId(1)).unwrap(), 2);
    assert_eq!(store.pin_count(AssetId(1)), 2);
    assert_eq!(store.unpin_asset(AssetId(1)), 1);
    assert_eq!(store.unpin_asset(AssetId(1)), 0);
    assert_eq!(store.unpin_asset(AssetId(1)), 0);
    assert_eq!(store.pin_count(AssetId(1)), 0);
    assert!(store.is_referenced(AssetId(1)));
    assert!(matches!(
        store.pin_asset(AssetId(99)),
        Err(AssetError::NotFound(_))
    ));

    assert!(store.release_scope(&scope));
    assert!(scope.loaded_assets().is_empty());
    assert!(!store.release_scope(&scope));
    assert_eq!(store.scope_count(), 0);
    for id in [1, 2, 3] {
        assert_eq!(store.scope_ref_count(AssetId(id)), 0);
        assert!(!store.is_referenced(AssetId(id)));
    }
    drop(runtime);
}

#[test]
fn scope_failure_clears_partial_results_and_cancels_remaining() {
    let mut volume = MemoryVolume::new();
    let first = add_chunk(&mut volume, b"first");
    let tampered_hash = ContentHash::hash(b"second");
    volume
        .insert(
            ChunkStore::locator_for(&tampered_hash),
            b"tampered".to_vec(),
        )
        .unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(record(
        1,
        first,
        5,
        vec![AssetDependency {
            asset_id: AssetId(2),
            kind: AssetDependencyKind::Strong,
        }],
    ));
    catalog.insert(record(2, tampered_hash, 6, Vec::new()));
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();

    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(2, 1));
    let scope = store.create_scope(&runtime, &[AssetId(1)]).unwrap();
    assert_eq!(scope.wait(), AssetScopeState::Failed);
    assert!(matches!(
        scope.error(),
        Some(AssetError::HashMismatch { .. })
    ));
    assert!(scope.loaded_assets().is_empty());
    assert!(store.release_scope(&scope));
    assert_eq!(store.scope_ref_count(AssetId(1)), 0);
    assert_eq!(store.scope_ref_count(AssetId(2)), 0);
    drop(runtime);
}

#[test]
fn strong_dependency_cycles_and_missing_strong_dependencies_are_rejected() {
    let mut volume = MemoryVolume::new();
    let payload = add_chunk(&mut volume, b"x");
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(record(
        10,
        payload,
        1,
        vec![AssetDependency {
            asset_id: AssetId(20),
            kind: AssetDependencyKind::Strong,
        }],
    ));
    catalog.insert(record(
        20,
        payload,
        1,
        vec![AssetDependency {
            asset_id: AssetId(10),
            kind: AssetDependencyKind::Strong,
        }],
    ));
    catalog.insert(record(
        30,
        payload,
        1,
        vec![AssetDependency {
            asset_id: AssetId(99),
            kind: AssetDependencyKind::Strong,
        }],
    ));
    catalog.insert(record(
        40,
        payload,
        1,
        vec![
            AssetDependency {
                asset_id: AssetId(98),
                kind: AssetDependencyKind::Optional,
            },
            AssetDependency {
                asset_id: AssetId(97),
                kind: AssetDependencyKind::Weak,
            },
        ],
    ));
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    assert!(matches!(
        store.resolve_closure(&[AssetId(10)]),
        Err(AssetError::DependencyCycle(_))
    ));
    assert!(matches!(
        store.resolve_closure(&[AssetId(30)]),
        Err(AssetError::MissingDependency {
            parent: AssetId(30),
            dependency: AssetId(99)
        })
    ));
    assert_eq!(
        store.resolve_closure(&[AssetId(40)]).unwrap(),
        vec![AssetId(40)]
    );
    assert!(matches!(
        store.resolve_closure(&[AssetId(77)]),
        Err(AssetError::NotFound(_))
    ));
    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(1, 1));
    assert!(matches!(
        store.create_scope(&runtime, &[AssetId(10)]),
        Err(AssetError::DependencyCycle(_))
    ));
    assert_eq!(store.scope_count(), 0);
    drop(runtime);
}
