use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use resonate_assets::{
    AssetCatalog, AssetError, AssetId, AssetLoadState, AssetRecord, AssetScopeState, ChunkStore,
    ContentHash, ContentStore, ContentVolume, MemoryVolume, VolumeCapabilities,
};
use resonate_task::{TaskRuntime, TaskRuntimeConfig};

fn record(id: u64, payload: &[u8]) -> AssetRecord {
    AssetRecord {
        id: AssetId(id),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![ContentHash::hash(payload)],
        size_hint: payload.len() as u64,
        dependencies: Vec::new(),
    }
}

fn memory_store(id: u64, payload: &[u8]) -> (ContentStore, TempStoreGuard) {
    let hash = ContentHash::hash(payload);
    let mut volume = MemoryVolume::new();
    volume
        .insert(ChunkStore::locator_for(&hash), payload.to_vec())
        .unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(record(id, payload));
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    (store, TempStoreGuard)
}

struct TempStoreGuard;

#[test]
fn async_load_completes_with_verified_bytes() {
    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(1, 1));
    let (store, _guard) = memory_store(1, b"async payload");
    let request = store.load_asset_async(&runtime, AssetId(1)).unwrap();
    assert_eq!(request.status(), AssetLoadState::Pending);
    assert!(request.take_result().is_none());

    let loaded = request.wait().unwrap();
    assert_eq!(loaded.bytes, b"async payload");
    assert_eq!(request.status(), AssetLoadState::Ready);
    assert!(request.is_done());
    assert!(!request.cancel());
    let taken = request.take_result().unwrap().unwrap();
    assert_eq!(taken.bytes, b"async payload");
    assert!(request.take_result().is_none());

    let missing = request_error(store.load_asset_async(&runtime, AssetId(9)));
    assert!(matches!(missing, AssetError::NotFound(_)));
    drop(runtime);
}

fn request_error(result: Result<resonate_assets::AssetLoadRequest, AssetError>) -> AssetError {
    match result {
        Ok(_) => panic!("expected prepare error"),
        Err(error) => error,
    }
}

#[test]
fn async_load_reports_hash_mismatch() {
    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(1, 1));
    let hash = ContentHash::hash(b"expected");
    let mut volume = MemoryVolume::new();
    volume
        .insert(ChunkStore::locator_for(&hash), b"tampered".to_vec())
        .unwrap();
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(2),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: 8,
        dependencies: Vec::new(),
    });
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let request = store.load_asset_async(&runtime, AssetId(2)).unwrap();
    let error = request.wait().unwrap_err();
    assert!(matches!(error, AssetError::HashMismatch { .. }));
    assert_eq!(request.status(), AssetLoadState::Failed);
    drop(request);
    drop(runtime);
}

type Signal = Arc<(Mutex<bool>, Condvar)>;

struct BlockingVolume {
    files: BTreeMap<String, Vec<u8>>,
    started: Signal,
    release: Signal,
    finished: Signal,
}

impl BlockingVolume {
    fn new(files: BTreeMap<String, Vec<u8>>) -> (Self, Signal, Signal, Signal) {
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new((Mutex::new(false), Condvar::new()));
        (
            Self {
                files,
                started: Arc::clone(&started),
                release: Arc::clone(&release),
                finished: Arc::clone(&finished),
            },
            started,
            release,
            finished,
        )
    }
}

impl ContentVolume for BlockingVolume {
    fn capabilities(&self) -> VolumeCapabilities {
        VolumeCapabilities {
            random_access: true,
            streaming: true,
            writable: false,
        }
    }

    fn contains(&self, locator: &str) -> Result<bool, AssetError> {
        Ok(self.files.contains_key(locator))
    }

    fn size(&self, locator: &str) -> Result<u64, AssetError> {
        self.files
            .get(locator)
            .map(|bytes| bytes.len() as u64)
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))
    }

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError> {
        let bytes = self
            .files
            .get(locator)
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))?;
        let size = bytes.len() as u64;
        let end = offset
            .checked_add(len as u64)
            .ok_or(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size,
            })?;
        if end > size {
            return Err(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size,
            });
        }
        {
            let mut started = self.started.0.lock().unwrap();
            *started = true;
            self.started.1.notify_all();
        }
        {
            let mut release = self.release.0.lock().unwrap();
            while !*release {
                release = self.release.1.wait(release).unwrap();
            }
        }
        {
            let mut finished = self.finished.0.lock().unwrap();
            *finished = true;
            self.finished.1.notify_all();
        }
        Ok(bytes[offset as usize..end as usize].to_vec())
    }
}

#[test]
fn async_load_can_be_cancelled_while_io_is_in_flight() {
    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(1, 1));
    let payload = b"cancel me".to_vec();
    let hash = ContentHash::hash(&payload);
    let mut files = BTreeMap::new();
    files.insert(ChunkStore::locator_for(&hash), payload.clone());
    let (volume, started, release, finished) = BlockingVolume::new(files);
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(3),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: payload.len() as u64,
        dependencies: Vec::new(),
    });
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();

    let request = store.load_asset_async(&runtime, AssetId(3)).unwrap();
    {
        let mut flag = started.0.lock().unwrap();
        while !*flag {
            flag = started.1.wait(flag).unwrap();
        }
    }
    assert_eq!(request.status(), AssetLoadState::Pending);
    assert!(request.cancel());
    assert!(!request.cancel());
    assert_eq!(request.status(), AssetLoadState::Cancelled);
    {
        let mut flag = release.0.lock().unwrap();
        *flag = true;
        release.1.notify_all();
    }
    {
        let mut flag = finished.0.lock().unwrap();
        let timeout = Duration::from_secs(5);
        while !*flag {
            let (guard, result) = finished.1.wait_timeout(flag, timeout).unwrap();
            flag = guard;
            assert!(!result.timed_out(), "blocking volume did not finish");
        }
    }
    assert_eq!(request.status(), AssetLoadState::Cancelled);
    assert!(matches!(request.wait(), Err(AssetError::Cancelled)));
    assert!(matches!(
        request.take_result(),
        Some(Err(AssetError::Cancelled))
    ));
    drop(request);
    // Ensure the worker has processed completion before shutdown.
    std::thread::sleep(Duration::from_millis(10));
    drop(runtime);
}

fn blocking_store(payload: &[u8], id: u64) -> (ContentStore, Signal, Signal, Signal, TaskRuntime) {
    let hash = ContentHash::hash(payload);
    let mut files = BTreeMap::new();
    files.insert(ChunkStore::locator_for(&hash), payload.to_vec());
    let (volume, started, release, finished) = BlockingVolume::new(files);
    let mut catalog = AssetCatalog::new(1);
    catalog.insert(AssetRecord {
        id: AssetId(id),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![hash],
        size_hint: payload.len() as u64,
        dependencies: Vec::new(),
    });
    let mut store = ContentStore::new();
    store.mount(Arc::new(volume), Arc::new(catalog), 0).unwrap();
    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(2, 1));
    (store, started, release, finished, runtime)
}

fn release_signal(signal: &Signal) {
    let mut flag = signal.0.lock().unwrap();
    *flag = true;
    signal.1.notify_all();
}

fn wait_signal(signal: &Signal) {
    let mut flag = signal.0.lock().unwrap();
    let timeout = Duration::from_secs(5);
    while !*flag {
        let (guard, result) = signal.1.wait_timeout(flag, timeout).unwrap();
        flag = guard;
        assert!(!result.timed_out(), "signal timed out");
    }
}

#[test]
fn async_load_deduplicates_in_flight_requests() {
    let (store, started, release, finished, runtime) = blocking_store(b"shared", 4);
    let first = store.load_asset_async(&runtime, AssetId(4)).unwrap();
    let second = store.load_asset_async(&runtime, AssetId(4)).unwrap();
    wait_signal(&started);
    assert_eq!(first.status(), AssetLoadState::Pending);
    assert!(second.cancel());
    assert_eq!(first.status(), AssetLoadState::Cancelled);
    release_signal(&release);
    wait_signal(&finished);
    std::thread::sleep(Duration::from_millis(10));

    // Completed/cancelled entries are evicted on the next request.
    let fresh = store.load_asset_async(&runtime, AssetId(4)).unwrap();
    let loaded = fresh.wait().unwrap();
    assert_eq!(loaded.bytes, b"shared");
    assert_eq!(fresh.status(), AssetLoadState::Ready);
    drop(runtime);
}

#[test]
fn scopes_share_in_flight_loads_without_stealing_results() {
    let (mut store, _started, release, _finished, runtime) = blocking_store(b"scope-shared", 5);
    let scope_one = store.create_scope(&runtime, &[AssetId(5)]).unwrap();
    let scope_two = store.create_scope(&runtime, &[AssetId(5)]).unwrap();
    release_signal(&release);
    assert_eq!(scope_one.wait(), AssetScopeState::Ready);
    assert_eq!(scope_two.wait(), AssetScopeState::Ready);
    assert_eq!(
        scope_one.loaded_asset(AssetId(5)).unwrap().bytes,
        b"scope-shared"
    );
    assert_eq!(
        scope_two.loaded_asset(AssetId(5)).unwrap().bytes,
        b"scope-shared"
    );
    assert!(store.release_scope(&scope_one));
    assert!(store.release_scope(&scope_two));
    assert_eq!(store.scope_ref_count(AssetId(5)), 0);
    drop(runtime);
}

#[test]
fn cancelling_one_scope_does_not_cancel_sibling_shared_load() {
    let (mut store, started, release, finished, runtime) = blocking_store(b"sibling", 6);
    let scope_one = store.create_scope(&runtime, &[AssetId(6)]).unwrap();
    let scope_two = store.create_scope(&runtime, &[AssetId(6)]).unwrap();
    wait_signal(&started);
    assert!(scope_one.cancel());
    assert_eq!(scope_one.state(), AssetScopeState::Cancelled);
    release_signal(&release);
    wait_signal(&finished);
    assert_eq!(scope_two.wait(), AssetScopeState::Ready);
    assert_eq!(
        scope_two.loaded_asset(AssetId(6)).unwrap().bytes,
        b"sibling"
    );
    assert!(store.release_scope(&scope_one));
    assert!(store.release_scope(&scope_two));
    drop(runtime);
}

#[test]
fn dropping_last_consumer_cancels_in_flight_load() {
    let (store, started, release, finished, runtime) = blocking_store(b"drop-cancel", 8);
    let first = store.load_asset_async(&runtime, AssetId(8)).unwrap();
    let second = store.load_asset_async(&runtime, AssetId(8)).unwrap();
    wait_signal(&started);
    drop(second);
    assert_eq!(first.status(), AssetLoadState::Pending);
    drop(first);
    release_signal(&release);
    wait_signal(&finished);
    std::thread::sleep(Duration::from_millis(10));
    let fresh = store.load_asset_async(&runtime, AssetId(8)).unwrap();
    assert_eq!(fresh.wait().unwrap().bytes, b"drop-cancel");
    drop(runtime);
}
