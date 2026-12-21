use resonate_schemas::AssetHandle;

/// Opaque numeric asset identity in runtime registries/catalogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetId(pub u64);

impl std::fmt::Display for AssetId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    generation: u32,
    asset_id: Option<AssetId>,
}

impl Slot {
    const fn empty() -> Self {
        Self {
            generation: 0,
            asset_id: None,
        }
    }
}

/// Runtime handle slot table with generation validation.
///
/// Handles are non-owning 8-byte values (`index`, `generation`); removing an
/// entry invalidates all existing handles to that slot.
#[derive(Debug, Default, Clone)]
pub struct AssetHandleTable {
    slots: Vec<Slot>,
    free_indices: Vec<u32>,
    len: usize,
}

impl AssetHandleTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, asset_id: AssetId) -> AssetHandle {
        let index = if let Some(index) = self.free_indices.pop() {
            index
        } else {
            self.slots.push(Slot::empty());
            (self.slots.len() - 1) as u32
        };
        let slot = &mut self.slots[index as usize];
        if slot.generation == 0 {
            slot.generation = 1;
        }
        slot.asset_id = Some(asset_id);
        self.len += 1;
        AssetHandle::new(index, slot.generation)
    }

    pub fn resolve(&self, handle: AssetHandle) -> Option<AssetId> {
        let slot = self.slots.get(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        slot.asset_id
    }

    pub fn remove(&mut self, handle: AssetHandle) -> Option<AssetId> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        let removed = slot.asset_id.take()?;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free_indices.push(handle.index);
        self.len -= 1;
        Some(removed)
    }

    pub fn contains(&self, handle: AssetHandle) -> bool {
        self.resolve(handle).is_some()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
