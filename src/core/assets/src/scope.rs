use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{AssetError, AssetId, AssetLoadRequest, AssetLoadState, LoadedAsset};

/// Identifier of an asset loading scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetScopeId(pub u64);

/// Coarse lifecycle state of an asset loading scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetScopeState {
    Loading,
    Ready,
    Failed,
    Cancelled,
}

struct ScopeShared {
    id: AssetScopeId,
    roots: Vec<AssetId>,
    assets: Vec<AssetId>,
    state: AssetScopeState,
    requests: BTreeMap<AssetId, AssetLoadRequest>,
    loaded: BTreeMap<AssetId, LoadedAsset>,
    error: Option<AssetError>,
}

/// Handle to one asynchronous load scope owning a root set and its strong
/// dependency closure.
#[derive(Clone)]
pub struct AssetScope {
    shared: Arc<Mutex<ScopeShared>>,
}

impl std::fmt::Debug for AssetScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetScope")
            .field("id", &self.id())
            .field("state", &self.state())
            .finish()
    }
}

impl AssetScope {
    pub(crate) fn new(
        id: AssetScopeId,
        roots: Vec<AssetId>,
        assets: Vec<AssetId>,
        requests: BTreeMap<AssetId, AssetLoadRequest>,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(ScopeShared {
                id,
                roots,
                assets,
                state: AssetScopeState::Loading,
                requests,
                loaded: BTreeMap::new(),
                error: None,
            })),
        }
    }

    pub fn id(&self) -> AssetScopeId {
        self.shared.lock().id
    }

    pub fn roots(&self) -> Vec<AssetId> {
        self.shared.lock().roots.clone()
    }

    pub fn assets(&self) -> Vec<AssetId> {
        self.shared.lock().assets.clone()
    }

    pub fn state(&self) -> AssetScopeState {
        self.shared.lock().state
    }

    pub fn error(&self) -> Option<AssetError> {
        self.shared.lock().error.clone()
    }

    pub fn loaded_assets(&self) -> Vec<AssetId> {
        self.shared.lock().loaded.keys().copied().collect()
    }

    pub fn loaded_asset(&self, asset_id: AssetId) -> Option<LoadedAsset> {
        self.shared.lock().loaded.get(&asset_id).cloned()
    }

    /// Advance completion state from finished load requests.
    pub fn poll(&self) -> AssetScopeState {
        let mut shared = self.shared.lock();
        if shared.state != AssetScopeState::Loading {
            return shared.state;
        }
        let ids: Vec<AssetId> = shared.requests.keys().copied().collect();
        let mut failure: Option<AssetError> = None;
        for id in ids {
            let outcome = {
                let request = match shared.requests.get(&id) {
                    Some(request) => request,
                    None => continue,
                };
                match request.status() {
                    AssetLoadState::Pending => None,
                    AssetLoadState::Cancelled => Some(Err(AssetError::Cancelled)),
                    AssetLoadState::Ready | AssetLoadState::Failed => {
                        Some(request.result().unwrap_or(Err(AssetError::Cancelled)))
                    }
                }
            };
            match outcome {
                None => {}
                Some(Ok(loaded)) => {
                    shared.requests.remove(&id);
                    shared.loaded.insert(id, loaded);
                }
                Some(Err(error)) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = failure {
            let cancelled = matches!(error, AssetError::Cancelled);
            shared.state = if cancelled {
                AssetScopeState::Cancelled
            } else {
                AssetScopeState::Failed
            };
            shared.error = Some(error);
            shared.loaded.clear();
            let remaining: Vec<AssetLoadRequest> =
                std::mem::take(&mut shared.requests).into_values().collect();
            drop(shared);
            drop(remaining);
            return if cancelled {
                AssetScopeState::Cancelled
            } else {
                AssetScopeState::Failed
            };
        }
        if shared.requests.is_empty() {
            shared.state = AssetScopeState::Ready;
        }
        shared.state
    }

    /// Cancel the scope if it is still loading. Returns false when already done.
    pub fn cancel(&self) -> bool {
        let mut shared = self.shared.lock();
        if shared.state != AssetScopeState::Loading {
            return false;
        }
        shared.state = AssetScopeState::Cancelled;
        shared.loaded.clear();
        shared.error = None;
        let requests = std::mem::take(&mut shared.requests);
        drop(shared);
        drop(requests);
        true
    }

    /// Release scope-owned state; pending requests are only cancelled when no
    /// other consumer still holds a handle.
    pub(crate) fn release(&self) {
        let mut shared = self.shared.lock();
        shared.state = AssetScopeState::Cancelled;
        shared.loaded.clear();
        shared.error = None;
        let requests = std::mem::take(&mut shared.requests);
        drop(shared);
        drop(requests);
    }

    /// Block until all requests settle, polling completion state.
    ///
    /// Intended for tools/tests and non-frame threads; frame code polls
    /// [`Self::poll`] at defined boundaries.
    pub fn wait(&self) -> AssetScopeState {
        loop {
            let state = self.poll();
            if state != AssetScopeState::Loading {
                return state;
            }
            let pending: Vec<AssetLoadRequest> = {
                let shared = self.shared.lock();
                if shared.state != AssetScopeState::Loading {
                    return shared.state;
                }
                shared.requests.values().cloned().collect()
            };
            if pending.is_empty() {
                continue;
            }
            for request in pending {
                let _ = request.wait();
            }
        }
    }
}
