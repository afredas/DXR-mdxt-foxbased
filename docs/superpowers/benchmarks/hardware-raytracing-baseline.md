# Hardware Ray Tracing Baseline Documentation

> **Status**: Hardware measurement currently unavailable; procedure and audit recorded for future execution.

---

## 1. Target Hardware Configuration

| Property | Value |
|----------|-------|
| GPU | NVIDIA GeForce RTX 5070 |
| VRAM | 12 GiB GDDR7 |
| Driver Version | 621.40 |
| DXR Tier | 1.1 capable (requires runtime verification) |
| OS | Windows 11 (build to be recorded at runtime) |
| CPU | (to be recorded at runtime) |
| System RAM | (to be recorded at runtime) |

---

## 2. Memory Budget Audit

### 2.1 Existing `VICTORY_MEMORY_CARD_MB` Handling

**File**: `crates/victory-gpu/src/memory.rs` and `crates/victory-gpu/src/shadow.rs`

The current implementation tracks memory by **title address pages** (64 KiB pages) mapped to **arena copies** on the GPU. Key findings:

#### Memory Module (`memory.rs`)
- **Arena size**: 64 MiB (`const ARENA: u64 = 64 << 20;`)
- **Max pages tracked**: 3 GiB (`const MOST: usize = 3 << 14;` = 49,152 pages x 64 KiB)
- **Directory**: 2 x 4 bytes per page (copy number + offset) for `MEMORY_PAGES` entries
- **Page size**: 64 KiB (`const PAGE: u64 = 1 << 16;`)
- **Windows**: Up to 512 small title buffer windows (`const WINDOWS: usize = 512;`)
- **Packed structure max**: 64 MiB (`const PACKED: u64 = 64 << 20;`)
- **Builder results return threshold**: 256 KiB (`const BACK: u64 = 256 << 10;`)

**Accounting behavior**:
- Pages are acquired lazily when shaders reference title addresses
- `Memory::map()` allocates pages from free list or creates new arenas
- Pages released when packed structures are gone (`Memory::gone()`)
- Sweep runs every 128 frames (`const SWEEP: usize = 128;`) to check liveness
- Fault-driven page acquisition capped at 128 pages/frame, 2048 total (`FAULTS`, `FAULTS_ALL`)

#### Shadow Module (`shadow.rs`) - Card Buffer Copies
- **Card buffer limits** scale with adapter VRAM budget:
  - <= 12 GiB budget: min 16 MiB, max 18% of budget (512-2048 MiB)
  - 12-20 GiB budget: min 4 MiB, max 2048 MiB
  - >= 20 GiB budget: min 1 MiB, max 25% of budget (capped at 8192 MiB)
- Overrides: `VICTORY_CARD_BUFFERS_MIN_MB`, `VICTORY_CARD_BUFFERS_MB`, `VICTORY_CARD_BUFFERS_MIN_KB`
- **Card copies tracked**: `CARD_BYTES[0]` (live copies), `CARD_BYTES[1]` ("before" twins)
- **Window copies in card memory**: `WINDOW_CARD_BYTES`, `WINDOW_MAPPED_BYTES`
- **Window card memory budget** (`default_window_card_mb`):
  - < 8 GiB VRAM: 0 MiB
  - 8 GiB VRAM: 737 MiB
  - 12 GiB VRAM (RTX 4070 Super): 1010 MiB
  - 24 GiB VRAM: 1024 MiB (capped)

#### Retirement Mechanism (`host.rs`)
- **`retire()` / `retire_resource()`**: Defer object destruction until GPU submissions complete
- **`bury_lag()`**: Default 64 submissions (16 if limited host RAM), configurable via `VICTORY_BURY_LAG`
- Objects queued in `RETIRED` VecDeque with submission number they wait for
- `bury(finished)` drains completed submissions, optionally on background thread (`VICTORY_BURY_ASIDE=1`)

### 2.2 Shared Fallback Reporting
- Current system uses `tracing::warn!` for budget exhaustion (COPIES limit, MOST pages limit)
- Card buffer refusal tracked in `CARD_REFUSED` (count + bytes)
- Window copies let go based on idle time (`vram_idle_ms`, `ram_idle_ms`) under VRAM/RAM pressure
- No unified "DXR memory" category exists yet -- this is what Task 3 will add

---

## 3. Reproducible Scene Availability

**Status**: Not yet verified in this worktree.

**Required for baseline**:
- Game build with deterministic camera path
- `victory.toml` configuration for consistent settings
- Known scene with ray-tracing workload (BVH build + traversal)
- Warm-up procedure documented
- Frame capture duration defined

**Action needed**: Verify if the main checkout has a reproducible scene, or document that measurement requires external game access.

---

## 4. Baseline Procedure (for when hardware/scene available)

### 4.1 Software Path Baseline (VICTORY_HW_RT=0 or unset)
1. Set environment: `VICTORY_HW_RT=0` (explicit)
2. Launch target scene at **3840x2160** (4K)
3. Warm-up: 60 seconds or 1800 frames (whichever comes first)
4. Capture: 30 seconds or 900 frames
5. Repeat **3 times** (separate process launches)
6. Record per run:
   - Median frame time (ms)
   - Frame time range (min/max/p99)
   - Process peak working set (MB)
   - Dedicated GPU memory (MB)
   - Shared GPU memory (MB)
   - BVH build time per frame (if available via diagnostics)
   - Ray traversal time per frame (if available via diagnostics)

### 4.2 Metrics to Collect
| Metric | Tool/Method |
|--------|-------------|
| Frame time | `VICTORY_FRAME_STATS=1` or external profiler (PIX, NSight) |
| Working set | `GetProcessMemoryInfo` or Task Manager |
| Dedicated GPU memory | `DXGI_QUERY_VIDEO_MEMORY_INFO` via `crate::host::video_memory()` |
| Shared GPU memory | Same as above |
| BVH build timing | `VICTORY_BVH_TRACE=1` |
| Ray traversal | Shader instrumentation or `VICTORY_BVH_TRACE=1` |

---

## 5. Current Limitations

1. **No GPU available in this environment** -- cannot run actual benchmarks
2. **No verified reproducible scene** in worktree -- needs game access
3. **Reference repo timings not transferable** -- per spec, do not substitute

---

## 6. Next Steps

When hardware and scene become available:
1. Execute baseline procedure above
2. Record results in this document (replace "Hardware measurement currently unavailable")
3. Proceed to Task 2 (HW RT capability + config tests)
4. Use baseline for comparison in Task 6 (E2E validation)

---

## Appendix: Key Code References

| Component | File | Key Functions/Constants |
|-----------|------|------------------------|
| Title memory by address | `memory.rs` | `Memory::map`, `Memory::gone`, `ARENA`, `MOST`, `PAGE` |
| Buffer shadow copies | `shadow.rs` | `card_limits`, `default_window_card_mb`, `CARD_BYTES` |
| Host retirement | `host.rs` | `retire`, `retire_resource`, `bury_lag`, `bury` |
| VRAM budget query | `host.rs` | `Host::video_memory` |
| Card buffer limits | `shadow.rs` | `default_card_limits_mb`, `resolve_card_limits` |
