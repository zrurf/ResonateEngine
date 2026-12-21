//! Memory domains, budgets, counters, and checked diagnostics
//!
//! A domain is the unit of ownership, budget, and accounting. Every allocation
//! is charged to exactly one domain and must be freed through the same domain.
//! Checked builds place an allocation header before the user pointer to detect
//! wrong-domain frees, layout mismatches, and double frees.

use core::alloc::Layout;
use core::ptr::{self, NonNull};
use parking_lot::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use crate::backend::{AllocatorBackend, SystemBackend, normalize_layout};
use crate::error::AllocError;
#[cfg(feature = "mimalloc")]
use crate::mimalloc_backend::MimallocBackend;

/// Whether allocation headers and tag accounting are compiled in.
pub(crate) const CHECKED: bool = cfg!(any(debug_assertions, feature = "checked"));

static NEXT_DOMAIN_ID: AtomicU64 = AtomicU64::new(1);

/// Memory domain configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainConfig {
    /// Diagnostic name of the domain.
    pub name: &'static str,
    /// Soft watermark in bytes; reported but not enforced.
    pub soft_limit: Option<usize>,
    /// Hard limit in bytes; allocations exceeding it fail with `BudgetExceeded`.
    pub hard_limit: Option<usize>,
}

impl DomainConfig {
    /// Create a configuration with no budgets.
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            soft_limit: None,
            hard_limit: None,
        }
    }

    /// Set the soft watermark in bytes.
    pub const fn with_soft_limit(mut self, bytes: usize) -> Self {
        self.soft_limit = Some(bytes);
        self
    }

    /// Set the hard limit in bytes.
    pub const fn with_hard_limit(mut self, bytes: usize) -> Self {
        self.hard_limit = Some(bytes);
        self
    }
}

/// Snapshot of domain or tag counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DomainCountersSnapshot {
    pub current_bytes: usize,
    pub peak_bytes: usize,
    pub alloc_count: u64,
    pub dealloc_count: u64,
    pub rejected_allocs: u64,
    pub budget_exceeded: u64,
}

#[derive(Debug, Default)]
struct Counters {
    current: AtomicUsize,
    peak: AtomicUsize,
    alloc_count: AtomicU64,
    dealloc_count: AtomicU64,
    rejected: AtomicU64,
    budget_exceeded: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> DomainCountersSnapshot {
        DomainCountersSnapshot {
            current_bytes: self.current.load(Ordering::SeqCst),
            peak_bytes: self.peak.load(Ordering::SeqCst),
            alloc_count: self.alloc_count.load(Ordering::SeqCst),
            dealloc_count: self.dealloc_count.load(Ordering::SeqCst),
            rejected_allocs: self.rejected.load(Ordering::SeqCst),
            budget_exceeded: self.budget_exceeded.load(Ordering::SeqCst),
        }
    }

    fn note_peak(&self, value: usize) {
        let mut peak = self.peak.load(Ordering::Relaxed);
        while value > peak {
            match self
                .peak
                .compare_exchange_weak(peak, value, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(actual) => peak = actual,
            }
        }
    }
}

type FastHashMap<K, V> = hashbrown::HashMap<
    K,
    V,
    std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>,
>;

#[derive(Debug)]
struct DomainInner {
    id: u64,
    name: &'static str,
    backend: Arc<dyn AllocatorBackend>,
    counters: Counters,
    soft_limit: Option<usize>,
    hard_limit: Option<usize>,
    tag_counters: Mutex<FastHashMap<&'static str, Arc<Counters>>>,
}

impl DomainInner {
    fn lock_tags(&self) -> MutexGuard<'_, FastHashMap<&'static str, Arc<Counters>>> {
        self.tag_counters.lock()
    }

    fn try_reserve(&self, size: usize) -> Result<(), AllocError> {
        let mut current = self.counters.current.load(Ordering::SeqCst);
        loop {
            let Some(new) = current.checked_add(size) else {
                return Err(AllocError::OutOfMemory);
            };
            if let Some(limit) = self.hard_limit
                && new > limit
            {
                return Err(AllocError::BudgetExceeded);
            }
            match self.counters.current.compare_exchange_weak(
                current,
                new,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => current = actual,
            }
        }
    }

    fn cancel_reservation(&self, size: usize) {
        let previous = self.counters.current.fetch_sub(size, Ordering::SeqCst);
        debug_assert!(previous >= size, "domain counter underflow");
    }

    fn commit_alloc(&self, size: usize, tag: Option<&'static str>) {
        self.counters.alloc_count.fetch_add(1, Ordering::Relaxed);
        let current = self.counters.current.load(Ordering::SeqCst);
        self.counters.note_peak(current);
        self.tag_add(tag, size);
    }

    fn release(&self, size: usize, tag: Option<&'static str>) {
        let previous = self.counters.current.fetch_sub(size, Ordering::SeqCst);
        debug_assert!(previous >= size, "domain counter underflow");
        self.counters.dealloc_count.fetch_add(1, Ordering::Relaxed);
        self.tag_remove(tag, size);
    }

    fn note_rejected(&self, budget_exceeded: bool) {
        self.counters.rejected.fetch_add(1, Ordering::Relaxed);
        if budget_exceeded {
            self.counters
                .budget_exceeded
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    fn tag_add(&self, tag: Option<&'static str>, size: usize) {
        if !CHECKED {
            return;
        }
        let Some(tag) = tag else {
            return;
        };
        let counter = {
            let mut map = self.lock_tags();
            map.entry(tag)
                .or_insert_with(|| Arc::new(Counters::default()))
                .clone()
        };
        counter.current.fetch_add(size, Ordering::Relaxed);
        counter.alloc_count.fetch_add(1, Ordering::Relaxed);
        let current = counter.current.load(Ordering::Relaxed);
        counter.note_peak(current);
    }

    fn tag_remove(&self, tag: Option<&'static str>, size: usize) {
        if !CHECKED {
            return;
        }
        let Some(tag) = tag else {
            return;
        };
        let counter = self.lock_tags().get(tag).cloned();
        if let Some(counter) = counter {
            let previous = counter.current.fetch_sub(size, Ordering::Relaxed);
            debug_assert!(previous >= size, "tag counter underflow");
            counter.dealloc_count.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Copy)]
struct CheckedAllocation {
    domain_id: u64,
    base_ptr: usize,
    layout: Layout,
    tag: Option<&'static str>,
}

fn checked_allocations() -> &'static Mutex<FastHashMap<usize, CheckedAllocation>> {
    static LIVE: OnceLock<Mutex<FastHashMap<usize, CheckedAllocation>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(FastHashMap::default()))
}

fn lock_checked_allocations() -> MutexGuard<'static, FastHashMap<usize, CheckedAllocation>> {
    checked_allocations().lock()
}

/// Owned allocation domain with budgets, counters, and optional tag tracking.
///
/// Cloning a domain yields another handle to the same counters and backend.
#[derive(Debug, Clone)]
pub struct MemoryDomain {
    inner: Arc<DomainInner>,
}

impl MemoryDomain {
    /// Create a domain over the given backend.
    pub fn new(backend: Arc<dyn AllocatorBackend>, config: DomainConfig) -> Self {
        let id = NEXT_DOMAIN_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::new(DomainInner {
                id,
                name: config.name,
                backend,
                counters: Counters::default(),
                soft_limit: config.soft_limit,
                hard_limit: config.hard_limit,
                tag_counters: Mutex::new(FastHashMap::default()),
            }),
        }
    }

    /// Create a domain using the default backend (mimalloc when enabled, otherwise system).
    pub fn new_default(config: DomainConfig) -> Result<Self, AllocError> {
        Ok(MemorySystem::new_default()?.create_domain(config))
    }

    /// Unique domain identifier.
    pub fn id(&self) -> u64 {
        self.inner.id
    }

    /// Diagnostic domain name.
    pub fn name(&self) -> &'static str {
        self.inner.name
    }

    /// Backend name.
    pub fn backend_name(&self) -> &'static str {
        self.inner.backend.name()
    }

    /// Soft watermark in bytes.
    pub fn soft_limit(&self) -> Option<usize> {
        self.inner.soft_limit
    }

    /// Hard limit in bytes.
    pub fn hard_limit(&self) -> Option<usize> {
        self.inner.hard_limit
    }

    /// Whether current usage exceeds the soft watermark.
    pub fn over_soft_limit(&self) -> bool {
        self.inner
            .soft_limit
            .is_some_and(|limit| self.counters().current_bytes > limit)
    }

    /// Snapshot of domain counters.
    pub fn counters(&self) -> DomainCountersSnapshot {
        self.inner.counters.snapshot()
    }

    /// Snapshot of counters for a `'static` tag.
    ///
    /// Tag counters are maintained in checked builds only; returns `None` in
    /// release builds without the `checked` feature or for unknown tags.
    pub fn tag_counters(&self, tag: &'static str) -> Option<DomainCountersSnapshot> {
        if !CHECKED {
            return None;
        }
        self.inner.lock_tags().get(tag).map(|c| c.snapshot())
    }

    /// Allocate a block for `layout` with an optional diagnostic tag.
    ///
    /// Zero-sized layouts are valid and return an aligned non-null pointer.
    pub fn alloc(
        &self,
        layout: Layout,
        tag: Option<&'static str>,
    ) -> Result<NonNull<u8>, AllocError> {
        self.alloc_impl(layout, tag)
    }

    /// Allocate a zero-initialized block for `layout`.
    pub fn alloc_zeroed(
        &self,
        layout: Layout,
        tag: Option<&'static str>,
    ) -> Result<NonNull<u8>, AllocError> {
        let ptr = self.alloc_impl(layout, tag)?;
        // SAFETY: the allocation is valid for `layout.size()` bytes.
        unsafe {
            ptr::write_bytes(ptr.as_ptr(), 0, layout.size());
        }
        Ok(ptr)
    }

    fn alloc_impl(
        &self,
        layout: Layout,
        tag: Option<&'static str>,
    ) -> Result<NonNull<u8>, AllocError> {
        if CHECKED {
            self.checked_alloc(layout, tag)
        } else {
            let size = layout.size();
            if let Err(err) = self.inner.try_reserve(size) {
                self.inner
                    .note_rejected(matches!(err, AllocError::BudgetExceeded));
                return Err(err);
            }
            match self.inner.backend.alloc(normalize_layout(layout)) {
                Ok(ptr) => {
                    self.inner.commit_alloc(size, tag);
                    Ok(ptr)
                }
                Err(err) => {
                    self.inner.cancel_reservation(size);
                    self.inner.note_rejected(false);
                    Err(err)
                }
            }
        }
    }

    fn checked_alloc(
        &self,
        layout: Layout,
        tag: Option<&'static str>,
    ) -> Result<NonNull<u8>, AllocError> {
        let size = layout.size();
        if let Err(err) = self.inner.try_reserve(size) {
            self.inner
                .note_rejected(matches!(err, AllocError::BudgetExceeded));
            return Err(err);
        }
        let base = match self.inner.backend.alloc(layout) {
            Ok(base) => base,
            Err(err) => {
                self.inner.cancel_reservation(size);
                self.inner.note_rejected(false);
                return Err(err);
            }
        };
        lock_checked_allocations().insert(
            base.as_ptr() as usize,
            CheckedAllocation {
                domain_id: self.id(),
                base_ptr: base.as_ptr() as usize,
                layout,
                tag,
            },
        );
        self.inner.commit_alloc(size, tag);
        Ok(base)
    }

    /// Free a block previously allocated from this domain.
    ///
    /// # Safety
    ///
    /// `ptr` must have been returned by [`Self::alloc`] or [`Self::alloc_zeroed`]
    /// on this same domain with `layout` and must not have been freed.
    pub unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        if CHECKED {
            // SAFETY: caller upholds the allocation contract; checked validation
            // below turns common contract violations into explicit panics.
            unsafe {
                self.checked_dealloc(ptr, layout);
            }
        } else {
            self.inner.release(layout.size(), None);
            // SAFETY: caller guarantees the pointer and layout match a live allocation.
            unsafe {
                self.inner.backend.dealloc(ptr, normalize_layout(layout));
            }
        }
    }

    unsafe fn checked_dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
        let key = ptr.as_ptr() as usize;
        let allocation = {
            let mut live = lock_checked_allocations();
            let Some(allocation) = live.get(&key).copied() else {
                drop(live);
                panic!(
                    "resonate-memory: double free or invalid allocation in domain `{}`",
                    self.name()
                );
            };
            if allocation.domain_id != self.id() {
                drop(live);
                panic!(
                    "resonate-memory: allocation belongs to domain id {} but freed through domain `{}` (id {})",
                    allocation.domain_id,
                    self.name(),
                    self.id()
                );
            }
            if allocation.layout.size() != layout.size()
                || allocation.layout.align() != layout.align()
            {
                drop(live);
                panic!(
                    "resonate-memory: layout mismatch when freeing memory in domain `{}`",
                    self.name()
                );
            }
            live.remove(&key);
            allocation
        };
        self.inner.release(layout.size(), allocation.tag);
        // SAFETY: the live allocation table proved ownership and layout match.
        unsafe {
            self.inner.backend.dealloc(
                NonNull::new_unchecked(allocation.base_ptr as *mut u8),
                allocation.layout,
            );
        }
    }

    /// Reallocate a block, preserving `min(old_size, new_size)` bytes.
    ///
    /// The new block is allocated before the old block is freed, so the old
    /// block stays valid when the request fails.
    ///
    /// # Safety
    ///
    /// `ptr` must have been returned by this domain with `old_layout` and must
    /// not have been freed; `new_size` must be non-zero.
    pub unsafe fn realloc(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_size: usize,
    ) -> Result<NonNull<u8>, AllocError> {
        if new_size == 0 {
            return Err(AllocError::InvalidLayout);
        }
        let new_layout = Layout::from_size_align(new_size, old_layout.align())
            .map_err(|_| AllocError::InvalidLayout)?;
        let tag = if CHECKED {
            let key = ptr.as_ptr() as usize;
            let live = lock_checked_allocations();
            let Some(allocation) = live.get(&key).copied() else {
                drop(live);
                panic!(
                    "resonate-memory: double free or invalid allocation in domain `{}`",
                    self.name()
                );
            };
            if allocation.domain_id != self.id() {
                drop(live);
                panic!(
                    "resonate-memory: allocation belongs to domain id {} but freed through domain `{}` (id {})",
                    allocation.domain_id,
                    self.name(),
                    self.id()
                );
            }
            if allocation.layout.size() != old_layout.size()
                || allocation.layout.align() != old_layout.align()
            {
                drop(live);
                panic!(
                    "resonate-memory: layout mismatch when reallocating memory in domain `{}`",
                    self.name()
                );
            }
            allocation.tag
        } else {
            None
        };
        let new_ptr = self.alloc(new_layout, tag)?;
        let copy_len = old_layout.size().min(new_size);
        // SAFETY: both allocations are valid for `copy_len` bytes and disjoint.
        unsafe {
            ptr::copy_nonoverlapping(ptr.as_ptr(), new_ptr.as_ptr(), copy_len);
        }
        // SAFETY: the old allocation is still live and matches `old_layout`.
        unsafe {
            self.dealloc(ptr, old_layout);
        }
        Ok(new_ptr)
    }
}

/// Factory for memory domains sharing one allocator backend.
#[derive(Debug, Clone)]
pub struct MemorySystem {
    backend: Arc<dyn AllocatorBackend>,
}

impl MemorySystem {
    /// Create a memory system over the given backend.
    pub fn new(backend: Arc<dyn AllocatorBackend>) -> Self {
        Self { backend }
    }

    /// Create a memory system over the system allocator.
    pub fn system() -> Self {
        Self::new(Arc::new(SystemBackend))
    }

    /// Create a memory system over a dedicated mimalloc heap.
    #[cfg(feature = "mimalloc")]
    pub fn mimalloc() -> Result<Self, AllocError> {
        MimallocBackend::new().map(|backend| Self::new(Arc::new(backend)))
    }

    /// Create a memory system with the shared engine-default backend.
    pub fn new_default() -> Result<Self, AllocError> {
        static DEFAULT: OnceLock<Result<Arc<dyn AllocatorBackend>, AllocError>> = OnceLock::new();
        let backend = DEFAULT.get_or_init(|| {
            #[cfg(feature = "mimalloc")]
            {
                MimallocBackend::new().map(|backend| Arc::new(backend) as Arc<dyn AllocatorBackend>)
            }
            #[cfg(not(feature = "mimalloc"))]
            {
                Ok(Arc::new(SystemBackend) as Arc<dyn AllocatorBackend>)
            }
        });
        let backend = match backend {
            Ok(backend) => Arc::clone(backend),
            Err(error) => return Err(*error),
        };
        Ok(Self { backend })
    }

    /// Backend name.
    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    /// Backend capabilities.
    pub fn capabilities(&self) -> crate::backend::BackendCapabilities {
        self.backend.capabilities()
    }

    /// Create a new domain sharing this backend.
    pub fn create_domain(&self, config: DomainConfig) -> MemoryDomain {
        MemoryDomain::new(self.backend.clone(), config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Debug)]
    struct FailingBackend {
        remaining: AtomicUsize,
        system: SystemBackend,
    }

    impl FailingBackend {
        fn new(remaining: usize) -> Self {
            Self {
                remaining: AtomicUsize::new(remaining),
                system: SystemBackend,
            }
        }
    }

    impl AllocatorBackend for FailingBackend {
        fn name(&self) -> &'static str {
            "failing-test"
        }

        fn alloc(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
            let current = self.remaining.load(Ordering::SeqCst);
            if current == 0 {
                return Err(AllocError::OutOfMemory);
            }
            self.remaining.fetch_sub(1, Ordering::SeqCst);
            self.system.alloc(layout)
        }

        unsafe fn realloc(
            &self,
            ptr: NonNull<u8>,
            old_layout: Layout,
            new_size: usize,
        ) -> Result<NonNull<u8>, AllocError> {
            // SAFETY: forwarded from caller contract.
            unsafe { self.system.realloc(ptr, old_layout, new_size) }
        }

        unsafe fn dealloc(&self, ptr: NonNull<u8>, layout: Layout) {
            // SAFETY: forwarded from caller contract.
            unsafe { self.system.dealloc(ptr, layout) }
        }
    }

    /// Test backend that never frees or reuses memory, so headers stay intact.
    #[derive(Debug)]
    struct LeakyBackend {
        system: SystemBackend,
    }

    impl AllocatorBackend for LeakyBackend {
        fn name(&self) -> &'static str {
            "leaky-test"
        }

        fn alloc(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
            self.system.alloc(layout)
        }

        unsafe fn realloc(
            &self,
            _ptr: NonNull<u8>,
            _old_layout: Layout,
            _new_size: usize,
        ) -> Result<NonNull<u8>, AllocError> {
            Err(AllocError::OutOfMemory)
        }

        unsafe fn dealloc(&self, _ptr: NonNull<u8>, _layout: Layout) {}
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn domain_counts_and_budgets() {
        let domain = MemoryDomain::new(
            Arc::new(SystemBackend),
            DomainConfig::new("test").with_hard_limit(64),
        );
        assert!(domain.id() > 0);
        let l48 = layout(48, 8);
        let l32 = layout(32, 8);
        let p = domain.alloc(l48, None).unwrap();
        let counters = domain.counters();
        assert_eq!(counters.current_bytes, 48);
        assert_eq!(counters.peak_bytes, 48);
        assert_eq!(counters.alloc_count, 1);

        assert_eq!(domain.alloc(l32, None), Err(AllocError::BudgetExceeded));
        let counters = domain.counters();
        assert_eq!(counters.current_bytes, 48);
        assert_eq!(counters.rejected_allocs, 1);
        assert_eq!(counters.budget_exceeded, 1);

        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(p, l48) };
        let counters = domain.counters();
        assert_eq!(counters.current_bytes, 0);
        assert_eq!(counters.peak_bytes, 48);
        assert_eq!(counters.dealloc_count, 1);

        let l64 = layout(64, 8);
        let p = domain.alloc(l64, None).unwrap();
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(p, l64) };
        assert_eq!(domain.counters().current_bytes, 0);
    }

    #[test]
    fn backend_failure_rolls_back_reservation() {
        let backend = Arc::new(FailingBackend::new(1));
        let domain = MemoryDomain::new(backend, DomainConfig::new("failing"));
        let l16 = layout(16, 8);
        let p = domain.alloc(l16, None).unwrap();
        assert_eq!(domain.alloc(l16, None), Err(AllocError::OutOfMemory));
        let counters = domain.counters();
        assert_eq!(counters.current_bytes, 16);
        assert_eq!(counters.rejected_allocs, 1);
        assert_eq!(counters.alloc_count, 1);
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(p, l16) };
        assert_eq!(domain.counters().current_bytes, 0);
    }

    #[test]
    fn tag_counters_track_allocation_lifetime() {
        if !CHECKED {
            return;
        }
        let domain = MemoryDomain::new_default(DomainConfig::new("tagged")).unwrap();
        let l = layout(32, 16);
        let ptr = domain.alloc(l, Some("asset.load")).unwrap();
        let tag = domain.tag_counters("asset.load").unwrap();
        assert_eq!(tag.current_bytes, 32);
        assert_eq!(tag.alloc_count, 1);
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(ptr, l) };
        let tag = domain.tag_counters("asset.load").unwrap();
        assert_eq!(tag.current_bytes, 0);
        assert_eq!(tag.dealloc_count, 1);
        assert_eq!(domain.counters().current_bytes, 0);
    }

    #[test]
    fn cross_thread_alloc_and_free() {
        let system = MemorySystem::system();
        let domain = system.create_domain(DomainConfig::new("threads"));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let domain = domain.clone();
                std::thread::spawn(move || {
                    for index in 0..200usize {
                        let l = layout(16 + index % 64, 8);
                        let ptr = domain.alloc(l, None).unwrap();
                        // SAFETY: pointer and layout match the live allocation.
                        unsafe { domain.dealloc(ptr, l) };
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let counters = domain.counters();
        assert_eq!(counters.current_bytes, 0);
        assert_eq!(counters.alloc_count, 800);
        assert_eq!(counters.dealloc_count, 800);
    }

    #[test]
    fn zero_size_allocation_is_valid() {
        let domain = MemoryDomain::new_default(DomainConfig::new("zero")).unwrap();
        let zero = layout(0, 16);
        let ptr = domain.alloc(zero, None).unwrap();
        assert_eq!(ptr.as_ptr() as usize % 16, 0);
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(ptr, zero) };
        assert_eq!(domain.counters().current_bytes, 0);
        assert_eq!(domain.counters().alloc_count, 1);
    }

    fn assert_checked_panic(f: impl FnOnce()) -> String {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let payload = result.expect_err("expected panic");
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default()
    }

    #[test]
    fn checked_detects_wrong_domain() {
        if !CHECKED {
            return;
        }
        let a = MemoryDomain::new_default(DomainConfig::new("a")).unwrap();
        let b = MemoryDomain::new_default(DomainConfig::new("b")).unwrap();
        let l = layout(16, 8);
        let ptr = a.alloc(l, None).unwrap();
        let message = assert_checked_panic(|| {
            // SAFETY: intentionally wrong domain to trigger the checked diagnostic.
            unsafe { b.dealloc(ptr, l) };
        });
        assert!(message.contains("belongs to domain"), "{message}");
        // SAFETY: original domain still owns the allocation.
        unsafe { a.dealloc(ptr, l) };
    }

    #[test]
    fn checked_detects_double_free() {
        if !CHECKED {
            return;
        }
        let domain = MemoryDomain::new(
            Arc::new(LeakyBackend {
                system: SystemBackend,
            }),
            DomainConfig::new("leak"),
        );
        let l = layout(16, 8);
        let ptr = domain.alloc(l, None).unwrap();
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(ptr, l) };
        let message = assert_checked_panic(|| {
            // SAFETY: intentionally double frees to trigger the checked diagnostic.
            unsafe { domain.dealloc(ptr, l) };
        });
        assert!(message.contains("double free"), "{message}");
    }

    #[test]
    fn checked_detects_layout_mismatch() {
        if !CHECKED {
            return;
        }
        let domain = MemoryDomain::new(
            Arc::new(LeakyBackend {
                system: SystemBackend,
            }),
            DomainConfig::new("layout"),
        );
        let alloc_layout = layout(16, 8);
        let ptr = domain.alloc(alloc_layout, None).unwrap();
        let message = assert_checked_panic(|| {
            // SAFETY: intentionally uses the wrong layout to trigger the checked diagnostic.
            unsafe { domain.dealloc(ptr, layout(32, 8)) };
        });
        assert!(message.contains("layout mismatch"), "{message}");
    }

    #[test]
    fn realloc_preserves_contents_and_updates_counters() {
        let domain = MemoryDomain::new_default(DomainConfig::new("realloc")).unwrap();
        let old_layout = layout(16, 8);
        let ptr = domain.alloc(old_layout, None).unwrap();
        // SAFETY: allocation is valid for 16 bytes.
        unsafe {
            ptr::write_bytes(ptr.as_ptr(), 0x5A, 16);
        }
        // SAFETY: pointer and layout match the live allocation; new size is non-zero.
        let new_ptr = unsafe { domain.realloc(ptr, old_layout, 64).unwrap() };
        // SAFETY: new allocation is valid for 64 bytes.
        let bytes = unsafe { std::slice::from_raw_parts(new_ptr.as_ptr(), 16) };
        assert!(bytes.iter().all(|b| *b == 0x5A));
        assert_eq!(domain.counters().current_bytes, 64);
        let new_layout = layout(64, 8);
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(new_ptr, new_layout) };
        assert_eq!(domain.counters().current_bytes, 0);
        assert_eq!(domain.counters().alloc_count, 2);
        assert_eq!(domain.counters().dealloc_count, 2);
    }

    #[cfg(feature = "mimalloc")]
    #[test]
    fn default_memory_system_uses_mimalloc() {
        let system = MemorySystem::new_default().unwrap();
        assert_eq!(system.backend_name(), "mimalloc");
        assert!(system.capabilities().collect);
        let domain = system.create_domain(DomainConfig::new("mimalloc"));
        let l = layout(24, 8);
        let ptr = domain.alloc(l, None).unwrap();
        // SAFETY: pointer and layout match the live allocation.
        unsafe { domain.dealloc(ptr, l) };
    }
}
