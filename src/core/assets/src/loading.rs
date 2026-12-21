use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::{AssetError, AssetRecord, ChunkStore, ContentVolume, LoadedAsset};

/// Observable state of one asynchronous asset load request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLoadState {
    Pending,
    Ready,
    Failed,
    Cancelled,
}

pub(crate) struct LoadState {
    pub(crate) status: AssetLoadState,
    pub(crate) result: Option<Result<LoadedAsset, AssetError>>,
}

pub(crate) struct LoadShared {
    pub(crate) state: Mutex<LoadState>,
    pub(crate) condvar: Condvar,
    pub(crate) cancelled: AtomicBool,
    pub(crate) consumers: AtomicUsize,
}

/// Completion handle for an asynchronous asset load.
///
/// Clones represent shared consumers. Explicit [`Self::cancel`] cancels the
/// underlying load; dropping the final consumer handle cancels a still-pending
/// load without affecting sibling consumers that remain alive.
pub struct AssetLoadRequest {
    shared: Arc<LoadShared>,
}

impl Clone for AssetLoadRequest {
    fn clone(&self) -> Self {
        self.shared.consumers.fetch_add(1, Ordering::SeqCst);
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for AssetLoadRequest {
    fn drop(&mut self) {
        if self.shared.consumers.fetch_sub(1, Ordering::SeqCst) == 1 {
            cancel_shared(&self.shared);
        }
    }
}

impl std::fmt::Debug for AssetLoadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetLoadRequest")
            .field("status", &self.status())
            .finish()
    }
}

impl AssetLoadRequest {
    pub(crate) fn from_shared(shared: Arc<LoadShared>) -> Self {
        shared.consumers.fetch_add(1, Ordering::SeqCst);
        Self { shared }
    }

    pub fn status(&self) -> AssetLoadState {
        self.shared.state.lock().status
    }

    pub fn is_done(&self) -> bool {
        self.status() != AssetLoadState::Pending
    }

    /// Request cancellation; returns false if the load already completed.
    pub fn cancel(&self) -> bool {
        cancel_shared(&self.shared)
    }

    /// Clone the completed result without consuming it; returns `None` while
    /// pending. Shared requests use this so multiple scopes can observe the
    /// same completion.
    pub fn result(&self) -> Option<Result<LoadedAsset, AssetError>> {
        let state = self.shared.state.lock();
        match state.status {
            AssetLoadState::Pending => None,
            AssetLoadState::Cancelled => Some(Err(AssetError::Cancelled)),
            AssetLoadState::Ready | AssetLoadState::Failed => state.result.clone(),
        }
    }

    /// Take the completed result once; returns `None` while pending or after
    /// the result was already taken.
    pub fn take_result(&self) -> Option<Result<LoadedAsset, AssetError>> {
        let mut state = self.shared.state.lock();
        match state.status {
            AssetLoadState::Pending => None,
            AssetLoadState::Cancelled => Some(Err(AssetError::Cancelled)),
            AssetLoadState::Ready | AssetLoadState::Failed => state.result.take(),
        }
    }

    /// Block until the request completes. Intended for tools/tests and non-frame
    /// threads; frame code should poll via [`Self::status`]/[`Self::take_result`].
    pub fn wait(&self) -> Result<LoadedAsset, AssetError> {
        let mut state = self.shared.state.lock();
        while state.status == AssetLoadState::Pending {
            self.shared.condvar.wait(&mut state);
        }
        match state.status {
            AssetLoadState::Cancelled => Err(AssetError::Cancelled),
            _ => state.result.clone().unwrap_or(Err(AssetError::Cancelled)),
        }
    }
}

fn cancel_shared(shared: &LoadShared) -> bool {
    let mut state = shared.state.lock();
    if state.status != AssetLoadState::Pending {
        return false;
    }
    shared.cancelled.store(true, Ordering::SeqCst);
    state.status = AssetLoadState::Cancelled;
    state.result = None;
    shared.condvar.notify_all();
    true
}

pub(crate) fn new_load_shared() -> Arc<LoadShared> {
    Arc::new(LoadShared {
        state: Mutex::new(LoadState {
            status: AssetLoadState::Pending,
            result: None,
        }),
        condvar: Condvar::new(),
        cancelled: AtomicBool::new(false),
        consumers: AtomicUsize::new(0),
    })
}

pub(crate) fn shared_is_done(shared: &LoadShared) -> bool {
    shared.state.lock().status != AssetLoadState::Pending
}

pub(crate) fn finish_load(shared: &LoadShared, result: Result<LoadedAsset, AssetError>) {
    let mut state = shared.state.lock();
    if state.status != AssetLoadState::Pending {
        return;
    }
    state.status = match &result {
        Ok(_) => AssetLoadState::Ready,
        Err(_) => AssetLoadState::Failed,
    };
    state.result = Some(result);
    shared.condvar.notify_all();
}

/// Read and verify every chunk of a record on a content volume.
pub(crate) fn read_asset_chunks(
    volume: &Arc<dyn ContentVolume>,
    record: &AssetRecord,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<u8>, AssetError> {
    let chunks = ChunkStore::new(Arc::clone(volume));
    let mut bytes = Vec::new();
    for hash in &record.chunks {
        if cancelled.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err(AssetError::Cancelled);
        }
        bytes.extend_from_slice(&chunks.read_chunk(hash)?);
    }
    Ok(bytes)
}
