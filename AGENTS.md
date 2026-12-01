# Agent Handoff - Foxhound DXR Ray Tracing Fork

## Current State (2026-12-01)

**Repository**: https://github.com/afredas/DXR-mdxt-foxbased
**Release**: v0.9.0-dxr
**Last Commit**: d976a6a - "Add DXR ray tracing support to launcher"

---

## What Works

### Launcher (`launcher/Launcher.cs`)
- ✅ **Ray tracing toggle**: "Ray tracing" option (On/Off)
  - On → `VICTORY_BVH_BUILDER=1`, `VICTORY_AMBIENT=0` (real DXR)
  - Off → Ambient quality: Off/Low/Mid/High/Ultra (0/0.3/0.5/0.8/1.0)
- ✅ Builds with .NET Framework 4 compiler (`scripts/build-launcher.ps1 -Package`)
- ✅ Release package created with victory.exe (dist profile, x86-64-v3)

### Core Ray Tracing (victory-gpu / victory-shader)
- ✅ **BVH Builder**: All 52 compute programs translate, 53 pipelines created
- ✅ **Title Memory by Address**: 64 KiB pages, directory, fault tracking
- ✅ **Ray Test Emulation**: `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` in DXIL
- ✅ **Trace Programs**: 59/64 translate + irradiance cache
- ✅ **Builder All-or-None Rule**: All 53 pipelines or none run
- ✅ **Dynamic Structure Overlap Fix**: Size-asking dispatches execute synchronously (`behind.rs:654-671`)
- ✅ **GPU Hang Detection**: Worker::wait() uses 100ms timeout + GetDeviceRemovedReason() (`gpu.rs:84-115`)
- ✅ **Lane Timeout**: 1ms → 16ms (`behind.rs:267-293`)
- ✅ **All 1,112 tests pass**

---

## What's Incomplete (Next Work Items)

### Item 2: Capture Replay GPU Hang (HIGH PRIORITY)
**File**: `crates/victory-gpu/src/replay/play.rs` (3,668 lines)

**Problem**: Captures made with builder on/off hang GPU during replay. Cause unknown.

**Critical Finding**: The replay module does NOT use the async submission lane (LANE). It executes command lists directly via `ExecuteCommandLists` in `send()` function (~line 3150-3163). The fixes in `behind.rs` and `gpu.rs` help the main path but replay uses a different code path.

**Where to investigate**:
- `play.rs` `send()` function - direct ExecuteCommandLists
- `play.rs` `translate()` function - shader translation during replay
- Check if replay needs the same GPU hang detection as Worker::wait()

### Item 3: Shadow-Mask Trace Programs (5 programs)
**File**: `crates/victory-shader/src/resource.rs` (RootIndexedView)

**Problem**: 5 trace programs don't translate - they access structure address from descriptor heap via computed index.

**Root cause**: Host needs to provide address table by slot. RootIndexedView mechanism exists but needs host-side address table population.

**Files to modify**:
- `crates/victory-shader/src/resource.rs` - RootIndexedView, root_indexed_view()
- `crates/victory-gpu/src/shader_cache.rs` - serialization (line 354-361)
- Need host-side: when descriptor heap has structure addresses, build table for RootIndexedView

### Item 4: BVH Builder Performance (~40ms extra GPU/frame)
**File**: `crates/victory-gpu/src/draw.rs` (builder dispatch logic)

**Current**: `CopyForBVHUpdate` 13.3ms in 63 dispatches, traces 24ms/frame

**Optimization targets**:
- Reduce `CopyForBVHUpdate` dispatches
- Cache unpacked BVH forms across frames (full structure caching)
- Parallelize builder stages where possible
- Profile with `VICTORY_BVH_TRACE=1`

---

## Hybrid DXR Approach (Architecture)

**Current**: Title's compute shaders do traversal, hardware instruction emulated in DXIL

**Goal**: Build BVHs on host CPU, use native DXR for traversal

**What's needed**:
1. Host-side BVH builder (port GPU builder logic to Rust/CPU)
2. DXR acceleration structure creation (ID3D12Device5::CreateRaytracingAccelerationStructure)
3. Shader translation: replace `image_bvh_intersect_ray` calls with `TraceRay()` DXR intrinsics
4. Pipeline changes: ray generation, hit, miss shaders instead of compute traversal
5. Keep title's shading programs, only replace traversal loop

**Files involved**:
- `crates/victory-shader/src/bvh.rs` - reference implementation
- `crates/victory-shader/src/emit/lower.rs` - instruction lowering
- `crates/victory-gpu/src/pipeline.rs` - pipeline creation
- New: host BVH builder crate

---

## Full Structure Caching Across Frames

**Problem**: Static structures unpacked every frame (DecompressHeader, Box32/Box16Rehydration, LeafRehydration)

**Solution**: Cache unpacked BVH forms, only rebuild when structure changes

**Implementation**:
- Track structure modification timestamps
- Cache unpacked form in GPU memory
- Invalidate on dynamic structure update
- Reduces per-frame GPU work significantly

---

## Key Files Reference

| Area | File | Key Lines |
|------|------|-----------|
| Builder dispatch | `victory-gpu/src/draw.rs` | 3869-3940 |
| Builder all-or-none | `victory-gpu/src/pipeline.rs` | 239-361 |
| Async submission | `victory-gpu/src/queue/behind.rs` | 267-293, 526-545, 654-671 |
| GPU hang detection | `victory-gpu/src/replay/gpu.rs` | 84-115 |
| Replay main path | `victory-gpu/src/replay/play.rs` | 3150-3163 (send), translate() |
| Ray test reference | `victory-shader/src/bvh.rs` | all |
| Instruction lowering | `victory-shader/src/emit/lower.rs` | Lower::memory |
| Descriptor heap index | `victory-shader/src/resource.rs` | 131, 609 (RootIndexedView) |
| Shader cache | `victory-gpu/src/shader_cache.rs` | 354-361 |
| Ambient fallback | `victory-gpu/src/ambient.rs` | all |
| Launcher options | `launcher/Launcher.cs` | 443-506 (Options), 574-659 (Environment_) |

---

## Environment Variables Reference

| Variable | Purpose | Values |
|----------|---------|--------|
| `VICTORY_BVH_BUILDER` | Enable builder stages | 1/0 |
| `VICTORY_AMBIENT` | Ambient estimate share | 0, 0.3, 0.5, 0.8, 1.0, constant:<level> |
| `VICTORY_BVH_QUARANTINE` | Keep builder stores off title mem | 1/0 |
| `VICTORY_BVH_TRACE` | Debug: log sizes, copies | 1/0 |
| `VICTORY_BVH_BOUNDS` | Bound builder accesses | 1/0 |
| `VICTORY_BVH_SIZES_WAIT` | Wait for size queries (slow) | 1/0 |
| `VICTORY_BVH_FENCES` | Fences around atomics | 1/0 |
| `VICTORY_MEMORY_DUMP` | Dump arenas to folder | <path> |
| `VICTORY_LOG` | Log verbosity | full/warn |

---

## Build & Test Commands

```bash
# Build launcher
.\scripts\build-launcher.ps1          # Debug
.\scripts\build-launcher.ps1 -Package # Release package

# Build layer
cargo build --profile dist -p victory

# Run tests
cargo test                            # All 1,112 tests
cargo test -p victory_shader          # Shader tests
cargo test -p victory_gpu             # GPU tests

# Run with ray tracing
VICTORY_BVH_BUILDER=1 VICTORY_AMBIENT=0 .\target\launcher\Foxhound.exe
```

---

## Known Issues Log

1. **Dynamic structure overlap** - Partially fixed (sync size queries). Still: 8/65 good in light-10, 48/275 in light-15
2. **Replay GPU hang** - Unknown cause, different code path than main submission
3. **5 shadow-mask programs** - Don't translate (RootIndexedView address table needed)
4. **Builder performance** - ~40ms/frame extra GPU time
5. **Page faults** - 90/frame (was 2,500), reads return 0, stores dropped
6. **Instruction edge cases** - Rounding, tie-breaking, edge hits not documented

---

## Suggested Next Steps for New Agent

1. **Start with Item 2 (Replay)**: Read `play.rs` send() and translate(), add GPU hang detection like Worker::wait()
2. **Then Item 3 (Shadow-mask)**: Implement host-side address table for RootIndexedView
3. **Then Item 4 (Performance)**: Profile with VICTORY_BVH_TRACE=1, implement structure caching
4. **Long-term**: Hybrid DXR - host BVH build + DXR traversal

---

## Contact / Context

This fork adds DXR ray tracing to Foxhound (DirectX 12 translation layer for a console game).
Original: https://github.com/readmet3xt-lab/foxhound
Fork: https://github.com/afredas/DXR-mdxt-foxbased

The hybrid DXR approach is the end goal: build BVHs on host CPU, use native DXR for traversal instead of emulating `image_bvh_intersect_ray` in compute shaders.