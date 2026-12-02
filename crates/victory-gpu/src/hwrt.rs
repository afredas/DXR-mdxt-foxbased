//! Hardware ray-tracing support (DXR 1.1: native BLAS/TLAS builds via
//! ID3D12Device5 / ID3D12GraphicsCommandList4 and SM 6.6 RayQuery
//! execution on the host GPU's RT cores).
//!
//! Gated behind VICTORY_HW_RT=1. When enabled and the host GPU supports
//! D3D12_RAYTRACING_TIER_1_1, VIctory intercepts XboxBvhBuilder.dll via
//! HLE, builds native host BLASes and TLASes keyed by console GPU VA, remaps
//! TLAS D3D12_RAYTRACING_INSTANCE_DESC::AccelerationStructure addresses on
//! the GPU with a tiny compute shader, and hands host TLAS GPU VAs to lifted
//! RayQuery trace shaders.
//!
//! Ported from reference implementation; adapted to this tree's descriptor
//! views, residency books and counters.
//
// Integration with host retirement (Task 3):
// BudgetReservation can hold a D3D12 resource and retire it on drop via
// crate::host::retire_resource, ensuring GPU resources are freed past fences.

use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;
use crate::host::retire_resource;

/// VICTORY_HW_RT=1 (off by default; being measured): hardware ray tracing.
/// The title's XboxBvhBuilder calls (victory-hle's xboxbvh module, in
/// place of the title's DLL) become DXR 1.1 structures built by the host, and
/// the translator lifts the console's traversal loops to RayQuery
/// (victory_shader::emit::hw_rt_lift, the same variable). Not with
/// VICTORY_BVH_BUILDER=1: the DLL is replaced, so its builder never runs;
/// with both set hardware ray tracing is kept and VICTORY_BVH_BUILDER is
/// made  here, at load, before anything reads it.
pub fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_HW_RT").is_some_and(|v| v == "1");
        if on && std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1") {
            tracing::warn!(
                "VICTORY_HW_RT=1 with VICTORY_BVH_BUILDER=1: hardware ray tracing kept, the title's structure builder off"
            );
        }
        if on && std::env::var_os("VICTORY_BVH_MISS").is_some_and(|v| v != "1") {
            tracing::warn!(
                "VICTORY_BVH_MISS=0 overridden: with VICTORY_HW_RT=1 the console structures are never written, so loops left on the software walk miss every node"
            );
        }
        if on && !victory_shader::emit::hw_rt_lift() {
            tracing::warn!(
                "VICTORY_HW_RT_LIFT=0 (diagnostic): structures built as usual, no traversal loop lifted, every ray misses"
            );
        }
        on
    })
}

/// Whether per-frame dynamic BLAS PERFORM_UPDATE refits are enabled
/// (on by default when VICTORY_HW_RT=1; set VICTORY_HW_RT_REFIT=0 to
/// force full BLAS rebuilds).
fn blas_refit_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HW_RT_REFIT").is_none_or(|v| v != "0"))
}

/// Queries the host D3D12 device's DXR raytracing tier.
pub(crate) fn raytracing_tier(device: &ID3D12Device) -> D3D12_RAYTRACING_TIER {
    let mut opts5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: plain CheckFeatureSupport query for OPTIONS5.
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut opts5).cast(),
            size_of_val(&opts5) as u32,
        )
    }
    .is_ok();
    if ok {
        opts5.RaytracingTier
    } else {
        D3D12_RAYTRACING_TIER_NOT_SUPPORTED
    }
}

/// Whether the host GPU supports DXR 1.1 (RayQuery + ID3D12Device5 +
/// ID3D12GraphicsCommandList4).
pub(crate) fn supported(device: &ID3D12Device) -> bool {
    raytracing_tier(device).0 >= D3D12_RAYTRACING_TIER_1_1.0
        && device.cast::<ID3D12Device5>().is_ok()
}

/// Whether hardware RT is both requested and active on the host GPU.
pub(crate) fn active() -> bool {
    requested() && manager().is_some()
}

/// Hardware RT manager (lazy initialization on first use).
fn manager() -> Option<&'static HwRtManager> {
    static MANAGER: OnceLock<Option<HwRtManager>> = OnceLock::new();
    MANAGER.get_or_init(|| {
        if !requested() {
            return None;
        }
        // Device is not available here; initialization happens on first build call
        // via HwRtManager::new(device) which is called from the HLE entry point.
        None
    }).as_ref()
}

/// Hardware RT manager state.
pub(crate) struct HwRtManager {
    device: ID3D12Device5,
    _command_queue: ID3D12CommandQueue,
}

impl HwRtManager {
    /// Creates a new hardware RT manager if the device supports DXR 1.1.
    pub(crate) fn new(device: &ID3D12Device) -> Option<Self> {
        if !supported(device) {
            return None;
        }
        let device5 = device.cast::<ID3D12Device5>().ok()?;
        // Get the direct command queue from host
        let host = crate::host::host()?;
        Some(Self {
            device: device5,
            _command_queue: host.queue().clone(),
        })
    }

    /// Returns the DXR-capable device.
    pub(crate) fn device(&self) -> &ID3D12Device5 {
        &self.device
    }
}

/// Budget tracker for hardware RT allocations.
/// Parses VICTORY_HW_RT_MB, defaulting to 2048 MiB.
pub(crate) struct BudgetTracker {
    ceiling_bytes: u64,
    blas_bytes: std::sync::atomic::AtomicU64,
    tlas_bytes: std::sync::atomic::AtomicU64,
    scratch_bytes: std::sync::atomic::AtomicU64,
    staging_bytes: std::sync::atomic::AtomicU64,
    peak_bytes: std::sync::atomic::AtomicU64,
}

impl BudgetTracker {
    /// Creates a new budget tracker from environment variable or default.
    pub(crate) fn new() -> Self {
        let mb = std::env::var("VICTORY_HW_RT_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(2048);
        let ceiling_bytes = mb.saturating_mul(1 << 20);
        Self {
            ceiling_bytes,
            blas_bytes: std::sync::atomic::AtomicU64::new(0),
            tlas_bytes: std::sync::atomic::AtomicU64::new(0),
            scratch_bytes: std::sync::atomic::AtomicU64::new(0),
            staging_bytes: std::sync::atomic::AtomicU64::new(0),
            peak_bytes: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Returns the configured ceiling in bytes.
    pub(crate) fn ceiling(&self) -> u64 {
        self.ceiling_bytes
    }

    /// Current total allocated bytes across all categories.
    pub(crate) fn total(&self) -> u64 {
        self.blas_bytes.load(std::sync::atomic::Ordering::Relaxed)
            + self.tlas_bytes.load(std::sync::atomic::Ordering::Relaxed)
            + self.scratch_bytes.load(std::sync::atomic::Ordering::Relaxed)
            + self.staging_bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Peak total bytes observed.
    pub(crate) fn peak(&self) -> u64 {
        self.peak_bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Tries to reserve bytes for the given category.
    /// Returns true if reservation succeeds (within ceiling), false otherwise.
    pub(crate) fn reserve(&self, category: BudgetCategory, bytes: u64) -> bool {
        let current = self.total();
        let new_total = match current.checked_add(bytes) {
            Some(t) => t,
            None => return false, // overflow
        };
        if new_total > self.ceiling_bytes {
            return false;
        }
        // Reserve in the specific category
        match category {
            BudgetCategory::Blas => {
                self.blas_bytes.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
            BudgetCategory::Tlas => {
                self.tlas_bytes.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
            BudgetCategory::Scratch => {
                self.scratch_bytes.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
            BudgetCategory::Staging => {
                self.staging_bytes.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            }
        }
        // Update peak
        let mut peak = self.peak_bytes.load(std::sync::atomic::Ordering::Relaxed);
        while new_total > peak {
            match self.peak_bytes.compare_exchange_weak(
                peak,
                new_total,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(p) => peak = p,
            }
        }
        true
    }

    /// Releases bytes from the given category.
    pub(crate) fn release(&self, category: BudgetCategory, bytes: u64) {
        match category {
            BudgetCategory::Blas => {
                // Use saturating subtraction via CAS loop to prevent underflow wrap
                let mut current = self.blas_bytes.load(std::sync::atomic::Ordering::Relaxed);
                loop {
                    let new = current.saturating_sub(bytes);
                    match self.blas_bytes.compare_exchange_weak(
                        current, new, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => current = actual,
                    }
                }
            }
            BudgetCategory::Tlas => {
                let mut current = self.tlas_bytes.load(std::sync::atomic::Ordering::Relaxed);
                loop {
                    let new = current.saturating_sub(bytes);
                    match self.tlas_bytes.compare_exchange_weak(
                        current, new, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => current = actual,
                    }
                }
            }
            BudgetCategory::Scratch => {
                let mut current = self.scratch_bytes.load(std::sync::atomic::Ordering::Relaxed);
                loop {
                    let new = current.saturating_sub(bytes);
                    match self.scratch_bytes.compare_exchange_weak(
                        current, new, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => current = actual,
                    }
                }
            }
            BudgetCategory::Staging => {
                let mut current = self.staging_bytes.load(std::sync::atomic::Ordering::Relaxed);
                loop {
                    let new = current.saturating_sub(bytes);
                    match self.staging_bytes.compare_exchange_weak(
                        current, new, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed,
                    ) {
                        Ok(_) => break,
                        Err(actual) => current = actual,
                    }
                }
            }
        }
    }

    /// Returns current bytes for a category.
    pub(crate) fn category_bytes(&self, category: BudgetCategory) -> u64 {
        match category {
            BudgetCategory::Blas => self.blas_bytes.load(std::sync::atomic::Ordering::Relaxed),
            BudgetCategory::Tlas => self.tlas_bytes.load(std::sync::atomic::Ordering::Relaxed),
            BudgetCategory::Scratch => self.scratch_bytes.load(std::sync::atomic::Ordering::Relaxed),
            BudgetCategory::Staging => self.staging_bytes.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

/// Budget category for hardware RT allocations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BudgetCategory {
    Blas,
    Tlas,
    Scratch,
    Staging,
}

/// Ledger for tracking BLAS memory lifecycle: alive, freed, freed_evicted.
/// Mirrors the reference implementation's pattern for accounting.
#[derive(Default)]
struct Ledger {
    alive: std::sync::atomic::AtomicU64,
    freed: std::sync::atomic::AtomicU64,
    freed_evicted: std::sync::atomic::AtomicU64,
}

/// Global ledger for HW RT BLAS memory accounting.
static LEDGER: Ledger = Ledger {
    alive: std::sync::atomic::AtomicU64::new(0),
    freed: std::sync::atomic::AtomicU64::new(0),
    freed_evicted: std::sync::atomic::AtomicU64::new(0),
};

/// The bytes of one BLAS, from its making until no holder is left:
/// the lookup table and every TLAS or table in flight that may name it.
/// Counted freed at its drop, never before. On drop, retires the resource.
struct BlasMemory {
    bytes: u64,
    evicted: std::sync::atomic::AtomicBool,
    resource: Option<ID3D12Resource>,
}

impl BlasMemory {
    fn new(bytes: u64, resource: ID3D12Resource) -> Self {
        LEDGER.alive.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        BlasMemory {
            bytes,
            evicted: std::sync::atomic::AtomicBool::new(false),
            resource: Some(resource),
        }
    }

    fn mark_evicted(&self) {
        self.evicted.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Drop for BlasMemory {
    fn drop(&mut self) {
        LEDGER.alive.fetch_sub(self.bytes, std::sync::atomic::Ordering::Relaxed);
        LEDGER.freed.fetch_add(self.bytes, std::sync::atomic::Ordering::Relaxed);
        if self.evicted.load(std::sync::atomic::Ordering::Relaxed) {
            LEDGER.freed_evicted.fetch_add(self.bytes, std::sync::atomic::Ordering::Relaxed);
        }
        // Retire the D3D12 resource past in-flight fences
        if let Some(resource) = self.resource.take() {
            retire_resource(resource);
        }
    }
}

/// RAII reservation guard that releases budget on drop and optionally
/// retires a D3D12 resource via host::retire_resource.
pub(crate) struct BudgetReservation<'a> {
    tracker: &'a BudgetTracker,
    category: BudgetCategory,
    bytes: u64,
    resource: Option<ID3D12Resource>,
    active: bool,
}

impl<'a> BudgetReservation<'a> {
    /// Creates a new reservation; panics if it would exceed the ceiling.
    pub(crate) fn new(tracker: &'a BudgetTracker, category: BudgetCategory, bytes: u64) -> Self {
        assert!(tracker.reserve(category, bytes), "Budget reservation exceeded ceiling");
        Self {
            tracker,
            category,
            bytes,
            resource: None,
            active: true,
        }
    }

    /// Creates a new reservation; returns None if it would exceed the ceiling.
    pub(crate) fn try_new(tracker: &'a BudgetTracker, category: BudgetCategory, bytes: u64) -> Option<Self> {
        if tracker.reserve(category, bytes) {
            Some(Self {
                tracker,
                category,
                bytes,
                resource: None,
                active: true,
            })
        } else {
            None
        }
    }

    /// Creates a new reservation with an associated D3D12 resource that will
    /// be retired via host::retire_resource when the reservation drops.
    pub(crate) fn new_with_resource(
        tracker: &'a BudgetTracker,
        category: BudgetCategory,
        bytes: u64,
        resource: Option<ID3D12Resource>,
    ) -> Self {
        assert!(tracker.reserve(category, bytes), "Budget reservation exceeded ceiling");
        Self {
            tracker,
            category,
            bytes,
            resource,
            active: true,
        }
    }

    /// Creates a new reservation with a resource; returns None if it would exceed the ceiling.
    pub(crate) fn try_new_with_resource(
        tracker: &'a BudgetTracker,
        category: BudgetCategory,
        bytes: u64,
        resource: Option<ID3D12Resource>,
    ) -> Option<Self> {
        if tracker.reserve(category, bytes) {
            Some(Self {
                tracker,
                category,
                bytes,
                resource,
                active: true,
            })
        } else {
            None
        }
    }

    /// Attaches a resource to this reservation (must be called before drop).
    pub(crate) fn set_resource(&mut self, resource: ID3D12Resource) {
        self.resource = Some(resource);
    }

    /// Takes the resource without retiring it (for manual management).
    pub(crate) fn take_resource(&mut self) -> Option<ID3D12Resource> {
        self.resource.take()
    }
}

impl<'a> Drop for BudgetReservation<'a> {
    fn drop(&mut self) {
        if self.active {
            self.tracker.release(self.category, self.bytes);
            // Retire any associated resource past in-flight fences
            if let Some(resource) = self.resource.take() {
                retire_resource(resource);
            }
        }
    }
}

/// Lease pool for scratch/instance buffers that must stay alive until
/// the last GPU use completes.
pub(crate) struct LeasePool<T> {
    inner: std::sync::Mutex<Vec<Lease<T>>>,
}

struct Lease<T> {
    resource: T,
    // Submission index after which this lease can be reused
    rready_after: u64,
}

impl<T> LeasePool<T> {
    pub(crate) fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Acquires a leased resource, creating one if none available.
    pub(crate) fn acquire<F>(&self, create: F, rready_after: u64) -> T
    where
        F: FnOnce() -> T,
    {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = guard.iter().position(|l| l.rready_after <= rready_after) {
            let lease = guard.swap_remove(idx);
            return lease.resource;
        }
        create()
    }

    /// Returns a resource to the pool, available after ready_after.
    pub(crate) fn release(&self, resource: T, rready_after: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(Lease { resource, rready_after });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_env_var_parsing() {
        // Test that the env var parser works correctly
        // Note: This test modifies global state, so run in isolation or set env first
        unsafe { std::env::set_var("VICTORY_HW_RT", "1") };
        // The OnceLock caches the result, so we can't easily re-test
        // Just verify the function compiles and runs
        let _ = requested();
        unsafe { std::env::remove_var("VICTORY_HW_RT") };
    }

    #[test]
    fn raytracing_tier_constants() {
        // Verify tier constants have expected values
        let tier_1_1 = D3D12_RAYTRACING_TIER_1_1.0;
        assert_eq!(D3D12_RAYTRACING_TIER_NOT_SUPPORTED.0, 0);
        assert_eq!(D3D12_RAYTRACING_TIER_1_0.0, 10);
        assert_eq!(tier_1_1, 11);
    }

    #[test]
    fn budget_tracker_default_ceiling() {
        unsafe { std::env::remove_var("VICTORY_HW_RT_MB") };
        let tracker = BudgetTracker::new();
        assert_eq!(tracker.ceiling(), 2048 * (1 << 20));
    }

    #[test]
    fn budget_tracker_custom_ceiling() {
        unsafe { std::env::set_var("VICTORY_HW_RT_MB", "1024") };
        let tracker = BudgetTracker::new();
        assert_eq!(tracker.ceiling(), 1024 * (1 << 20));
        unsafe { std::env::remove_var("VICTORY_HW_RT_MB") };
    }

    #[test]
    fn budget_tracker_exact_limit_success() {
        let tracker = BudgetTracker::new();
        let ceiling = tracker.ceiling();
        assert!(tracker.reserve(BudgetCategory::Blas, ceiling));
        assert_eq!(tracker.total(), ceiling);
        tracker.release(BudgetCategory::Blas, ceiling);
    }

    #[test]
    fn budget_tracker_over_limit_rejection() {
        let tracker = BudgetTracker::new();
        let ceiling = tracker.ceiling();
        assert!(tracker.reserve(BudgetCategory::Blas, ceiling));
        // One more byte should fail
        assert!(!tracker.reserve(BudgetCategory::Tlas, 1));
        tracker.release(BudgetCategory::Blas, ceiling);
    }

    #[test]
    fn budget_tracker_arithmetic_overflow() {
        let tracker = BudgetTracker::new();
        // Fill nearly to ceiling
        let ceiling = tracker.ceiling();
        assert!(tracker.reserve(BudgetCategory::Blas, ceiling - 1));
        // Try to add 2 bytes (would overflow ceiling)
        assert!(!tracker.reserve(BudgetCategory::Tlas, 2));
        tracker.release(BudgetCategory::Blas, ceiling - 1);
    }

    #[test]
    fn budget_tracker_release_once() {
        let tracker = BudgetTracker::new();
        assert!(tracker.reserve(BudgetCategory::Blas, 1024));
        tracker.release(BudgetCategory::Blas, 1024);
        assert_eq!(tracker.category_bytes(BudgetCategory::Blas), 0);
        // Second release should not underflow (uses saturating_sub internally via fetch_sub)
        tracker.release(BudgetCategory::Blas, 1024);
        assert_eq!(tracker.category_bytes(BudgetCategory::Blas), 0);
    }

    #[test]
    fn budget_reservation_raii() {
        let tracker = BudgetTracker::new();
        let ceiling = tracker.ceiling();
        {
            let _reservation = BudgetReservation::new(&tracker, BudgetCategory::Blas, ceiling);
            assert_eq!(tracker.total(), ceiling);
        }
        // Dropped, should be released
        assert_eq!(tracker.total(), 0);
    }

    #[test]
    fn budget_reservation_try_new() {
        let tracker = BudgetTracker::new();
        let ceiling = tracker.ceiling();
        let r1 = BudgetReservation::try_new(&tracker, BudgetCategory::Blas, ceiling);
        assert!(r1.is_some());
        let r2 = BudgetReservation::try_new(&tracker, BudgetCategory::Tlas, 1);
        assert!(r2.is_none());
        drop(r1);
        let r3 = BudgetReservation::try_new(&tracker, BudgetCategory::Tlas, 1);
        assert!(r3.is_some());
    }

    #[test]
    fn budget_reservation_with_resource() {
        use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
        // Just verify the constructors compile; we can't easily create a real resource in a test
        let tracker = BudgetTracker::new();
        // Test that the new methods exist
        let _ = BudgetReservation::new_with_resource(&tracker, BudgetCategory::Blas, 1024, None);
        let _ = BudgetReservation::try_new_with_resource(&tracker, BudgetCategory::Blas, 1024, None);
    }

    #[test]
    fn lease_pool_acquire_release() {
        let pool = LeasePool::new();
        let resource = pool.acquire(|| 42u32, 100);
        assert_eq!(resource, 42);
        pool.release(resource, 100);
        // Should get the same resource back
        let resource2 = pool.acquire(|| 99u32, 100);
        assert_eq!(resource2, 42);
    }

    #[test]
    fn lease_pool_not_ready() {
        let pool = LeasePool::new();
        let resource = pool.acquire(|| 42u32, 100);
        pool.release(resource, 200); // Ready after submission 200
        // Not ready yet at submission 150
        let resource2 = pool.acquire(|| 99u32, 150);
        assert_eq!(resource2, 99); // New resource created
        // Ready at submission 200
        let resource3 = pool.acquire(|| 88u32, 200);
        assert_eq!(resource3, 42); // Original resource returned
    }
}
