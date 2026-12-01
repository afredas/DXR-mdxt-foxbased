# Foxhound - DirectX 12 Translation Layer with DXR Ray Tracing

This is a fork of Foxhound (DirectX 12 translation layer) with working ray tracing support via a hybrid DXR approach.

## Project Overview

Foxhound translates a console game's graphics commands to run on Windows via DirectX 12. This fork adds:
- **Hybrid DXR Ray Tracing**: Build BVHs on host CPU, use DXR for traversal
- **Full Structure Caching**: Cache unpacked BVH forms across frames
- **Ray Tracing Quality Settings**: Off/Low/Mid/High/Ultra via launcher

## Key Architecture

### Ray Tracing Implementation
- **BVH Builder** (52 compute programs from `XboxBvhBuilder.dll`): Translated and runs on GPU
- **Traversal**: Title's own compute shaders (64 programs) using `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` instructions (emulated in DXIL)
- **Title Memory**: 64 KiB pages in arenas, directory with entries per page, fault tracking
- **Environment Variables**:
  - `VICTORY_BVH_BUILDER=1` - enables builder stages (all-or-none rule: all 53 pipelines must have host pipelines)
  - `VICTORY_AMBIENT=<share>` - ambient estimate fallback (0=off, 0.3=low, 0.5=mid, 0.8=high, 1.0=ultra)
  - `VICTORY_BVH_QUARANTINE=1` - keeps builder stores out of title memory for testing

### Launcher (`launcher/Launcher.cs`)
- C# WinForms launcher built with .NET Framework 4 compiler (no install needed)
- **Ray tracing option**: `raytracing=on|off` → sets `VICTORY_BVH_BUILDER=1` and `VICTORY_AMBIENT=0`
- **Quality setting**: `ambient=off|low|mid|high|ultra` → only applies when ray tracing is OFF
- Build: `scripts/build-launcher.ps1`

### Critical Files
- `crates/victory-gpu/src/draw.rs` - Builder dispatch logic (lines ~3869-3940)
- `crates/victory-gpu/src/pipeline.rs` - Builder all-or-none rule (`is_builder`, `builder_runs`, `builder_rests`)
- `crates/victory-gpu/src/queue/behind.rs` - Async submission lane, dynamic structure overlap fix
- `crates/victory-gpu/src/replay/gpu.rs` - Worker::wait() with 100ms timeout for GPU hang detection
- `crates/victory-shader/src/bvh.rs` - Reference implementation of node intersection tests
- `crates/victory-shader/src/resource.rs` - RootIndexedView for descriptor heap computed indices

## Known Issues (from fork-ray-tracing.md)

1. **Dynamic structure overlap** (Item 2 partially fixed): 8/65 structures good in light-10, 48/275 in light-15. Fixed by executing size-asking builder dispatches synchronously in `behind.rs:654-671`.

2. **Capture replay GPU hang** (Item 2): Replays hang the GPU (cause unknown). Worker::wait() fixed with 100ms timeout + `GetDeviceRemovedReason()` checks. Note: replay module (`play.rs`) does NOT use the async submission lane - it executes command lists directly.

3. **Shadow-mask trace programs** (Item 3): 5 trace programs don't translate - they access structure addresses via descriptor heap computed indices. Need host-side address table via RootIndexedView mechanism.

4. **BVH builder performance** (Item 4): ~40ms extra GPU/frame. `CopyForBVHUpdate` 13.3ms in 63 dispatches.

## Development Workflow

### Building
```bash
# Build launcher
.\scripts\build-launcher.ps1

# Build layer (release)
cargo build --profile dist -p victory

# Run tests
cargo test
```

### Testing Ray Tracing
```bash
# Enable via launcher (sets VICTORY_BVH_BUILDER=1)
# Or via environment:
VICTORY_BVH_BUILDER=1 VICTORY_AMBIENT=0 .\target\launcher\Foxhound.exe
```

### Key Environment Variables for Debugging
- `VICTORY_BVH_TRACE=1` - logs structure sizes, copies
- `VICTORY_BVH_BOUNDS=1` - bounds builder accesses
- `VICTORY_MEMORY_DUMP=<folder>` - dumps arenas
- `VICTORY_LOG=warn` - reduce log verbosity

## Agent Instructions for Future Changes

When making changes to this fork:

1. **Ray tracing changes** - Focus on `victory-gpu/src/draw.rs`, `pipeline.rs`, `queue/behind.rs`
2. **Shader translation** - `victory-shader/src/emit/lower.rs`, `bvh.rs`, `resource.rs`
3. **Launcher UI** - `launcher/Launcher.cs` (Settings.Options(), Settings.Environment_())
4. **Replay system** - `victory-gpu/src/replay/play.rs` (3668 lines), `gpu.rs`
5. **Ambient fallback** - `victory-gpu/src/ambient.rs`

### Rules
- Maintain the builder all-or-none rule (all 53 pipelines or none)
- Late submission system: builder submissions land up to 2 frames late
- Dynamic structure overlap: execute size-asking dispatches synchronously
- RootIndexedView for descriptor heap computed index translation
- 1,112 tests must pass (run `cargo test`)

## Repository
Target: `DXR-mdxt-foxbased` (to be created on GitHub)