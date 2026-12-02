# Optional Hardware Ray Tracing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port an opt-in DXR 1.1 acceleration-structure and `RayQuery` path into this `mdxt` checkout, with bounded/reportable memory and the existing software path preserved as fallback.

**Architecture:** Adapt the working reference implementation in `C:\Users\cocoa\victory-ma-review` to this checkout’s GPU, HLE, shader, descriptor, residency, and lifetime interfaces. Keep DXR opt-in, use software translation whenever DXR is unavailable or a traversal shape cannot be proven safe to lift, and account for hardware-RT allocations separately from existing memory-by-address pages.

**Tech Stack:** Rust 2024 workspace, D3D12/DXR via `windows`, translated DXIL, Cargo unit tests, and Windows GPU smoke/benchmark runs.

**Spec:** `docs/superpowers/specs/2026-12-01-hardware-raytracing-performance-design.md`

## Global Constraints

- `VICTORY_HW_RT=1` is opt-in and off by default.
- The existing software builder/traversal remains the default and compatibility fallback.
- DXR allocations must not exceed the configured hardware-RT ceiling; do not recycle memory while GPU work can still reference it.
- `VICTORY_HW_RT_MB` defaults to `2048` MiB.
- Do not alter image quality, resolution, ray count, or game settings automatically.
- Do not claim a speedup without measurements from the same repeatable workload.
- Preserve unrelated launcher, replay-diagnostic, and documentation work in the existing worktree.

---

## Codebase Map

The target currently has no `victory-gpu/src/hwrt.rs` or shader `emit/rayquery.rs`.
The reference has these corresponding integration points:

- GPU module and DXR manager: reference `crates/victory-gpu/src/lib.rs`,
  `hwrt.rs`, `host.rs`, `pipeline.rs`, `shader_cache.rs`, and `draw.rs`.
- HLE interception: reference `crates/victory-hle/src/modules/xboxbvh.rs`.
- Shader detection/lowering: reference `crates/victory-shader/src/emit/mod.rs`,
  `rayquery.rs`, `rayquery_tests.rs`, `lower.rs`, and shader root binding code.
- Existing target memory accounting: `crates/victory-gpu/src/memory.rs`,
  `shadow.rs`, and the current `VICTORY_MEMORY_CARD_MB` handling.

Port code selectively. Do not copy entire reference files without adapting
their interfaces or carrying over their tests.

## Task 1: Record a Software Baseline and Audit Existing Budgets

**Files:**
- Create: `docs/superpowers/benchmarks/hardware-raytracing-baseline.md`
- Inspect only: `crates/victory-gpu/src/memory.rs`,
  `crates/victory-gpu/src/shadow.rs`, and the reference `hwrt.rs`.

- [ ] Record the exact GPU, driver, game build/settings, display resolution,
  scene/camera path, warm-up, sample duration, and available GPU/RAM telemetry.
- [ ] Run the current software path at 3840x2160 for at least three repeated
  samples when a compatible GPU and reproducible scene are available.
- [ ] Record median and range for frame time, process peak working set,
  dedicated/shared GPU memory, and existing BVH/build timings.
- [ ] If the required device or scene is unavailable, record that explicitly;
  do not substitute the reference repo's timings.
- [ ] Audit whether existing `VICTORY_MEMORY_CARD_MB` counts reserved bytes,
  when it releases accounting, and how shared-memory fallback is reported.

**Deliverable:** A checked-in baseline procedure/results file or a precise
record that hardware measurement is currently unavailable. No performance
claim is made in this task.

## Task 2: Add Hardware-RT Capability and Configuration Tests

**Files:**
- Modify: `crates/victory-gpu/src/lib.rs`
- Create: `crates/victory-gpu/src/hwrt.rs`
- Test: unit tests in `crates/victory-gpu/src/hwrt.rs`

**Interfaces:**
- `requested() -> bool` reads `VICTORY_HW_RT=1`.
- `supported(device: &ID3D12Device) -> bool` requires DXR 1.1 and the needed
  device interface.
- `active() -> bool` is true only after successful manager initialization.

- [ ] Add failing tests for the environment-variable parser and an isolated
  helper that decides whether a reported ray-tracing tier satisfies DXR 1.1.
- [ ] Run `cargo test -p victory_gpu hwrt::tests` and verify the new tests fail
  before implementation.
- [ ] Implement the helpers and add `pub mod hwrt` behind the same Windows
  feature/platform conditions as other D3D12 GPU modules.
- [ ] Run `cargo test -p victory_gpu hwrt::tests` and `cargo check -p victory`.
- [ ] Verify `VICTORY_HW_RT` unset or `0` leaves current builder selection
  unchanged; when both hardware RT and builder switches are `1`, emit a
  diagnostic and select exactly one structure-building path.

## Task 3: Add Safe Budget Accounting and Allocation Lifetime Rules

**Files:**
- Modify: `crates/victory-gpu/src/hwrt.rs`
- Inspect/adapt: `crates/victory-gpu/src/host.rs`,
  `crates/victory-gpu/src/memory.rs`, and the reference `hwrt.rs`
- Test: unit tests in `crates/victory-gpu/src/hwrt.rs`

**Interfaces:**
- A budget tracker parses `VICTORY_HW_RT_MB`, defaulting to `2048` MiB.
- Allocation reservation succeeds only if checked arithmetic proves the
  post-reservation total is within the ceiling.
- A reservation is released only after the resource is no longer live and
  its final GPU use has completed.

- [ ] Add failing unit tests for exact-limit success, over-limit rejection,
  arithmetic overflow, and releasing a reservation once (not twice).
- [ ] Run `cargo test -p victory_gpu hwrt::budget` and verify those tests fail.
- [ ] Implement the budget tracker with separate counters for BLAS, TLAS,
  scratch/temporary, and CPU staging; do not count existing address-backed
  pages in the DXR counter.
- [ ] Implement an RAII reservation/retirement path using the target host's
  GPU-completion retirement mechanism; do not free in-flight resources.
- [ ] Test safe eviction eligibility: only unreferenced, reconstructible
  structures may be evicted; if the live set cannot fit, refuse the DXR
  allocation and report fallback.
- [ ] Run `cargo test -p victory_gpu hwrt::budget` and
  `cargo test -p victory_gpu`.

## Task 4: Port DXR Build/Refit and HLE Entry Points

**Files:**
- Modify: `crates/victory-gpu/src/lib.rs`
- Modify: `crates/victory-gpu/src/hwrt.rs`
- Create: `crates/victory-hle/src/modules/xboxbvh.rs`
- Modify: `crates/victory-hle/src/modules/mod.rs`
- Adapt integration points: `crates/victory-gpu/src/host.rs`,
  `draw.rs`, `descriptor.rs`, `resource.rs`, `residency.rs`, and `shadow.rs`
- Tests: ABI/layout and helper tests in `hwrt.rs`; target-specific HLE tests
  where existing test patterns permit

- [ ] Port the reference ABI structs for Xbox BVH build inputs and add compile
  time size assertions plus tests for their expected layouts.
- [ ] Port the HLE entry-point routing for prebuild-info, single/batched build,
  rehydrate, and acceleration-structure copy operations.
- [ ] Implement owned build-operation records so asynchronous/thin submission
  does not retain borrowed title pointers.
- [ ] Implement DXR capability-gated BLAS/TLAS build/refit using the target
  command-list interfaces and the Task 3 reservation/retirement mechanism.
- [ ] Keep per-build scratch and instance buffers alive through the final GPU
  use; keep BLAS references alive for as long as a TLAS can name them.
- [ ] Port safe input handling for invalid indices, non-finite/out-of-range
  positions, and unavailable geometry without shifting title geometry indices.
- [ ] Implement title-address-to-host-TLAS remapping and descriptor lookup.
- [ ] Add diagnostics for build/refit/rebuild counts, live structure bytes,
  scratch bytes, evictions, and budget fallbacks.
- [ ] Run `cargo test -p victory_hle`, `cargo test -p victory_gpu`, and
  `cargo check -p victory`.

## Task 5: Port Conservative Shader `RayQuery` Lifting

**Files:**
- Modify: `crates/victory-shader/src/emit/mod.rs`
- Create: `crates/victory-shader/src/emit/rayquery.rs`
- Create/adapt: `crates/victory-shader/src/emit/rayquery_tests.rs`
- Modify: `crates/victory-shader/src/emit/lower.rs`,
  `shader.rs`, and root-resource binding code as required by the target
- Modify: `crates/victory-gpu/src/pipeline.rs` and
  `crates/victory-gpu/src/shader_cache.rs`

- [ ] Add synthetic shader tests for one recognized traversal template and
  one malformed/unsupported shape; verify both initially fail.
- [ ] Implement recognition and validation for the reference's supported
  traversal templates, including query parameters, candidate/committed hit
  values, and all loop live-outs.
- [ ] Emit DXIL `RayQuery` operations only when the whole traversal pattern
  and required TLAS binding are validated; otherwise retain existing software
  lowering without partially removing the traversal.
- [ ] Bind the host TLAS root SRV consistently with the target root-signature
  and descriptor layout.
- [ ] Include `VICTORY_HW_RT` and shader-lift diagnostic settings in the
  shader-cache key so software and hardware variants cannot collide.
- [ ] Add per-program counts for fully lifted, partly lifted, and software
  fallback shaders, including a reason when diagnostics are enabled.
- [ ] Run `cargo test -p victory_shader`, then `cargo test -p victory_gpu`.

## Task 6: End-to-End Fallback, Compatibility, and 4K Validation

**Files:**
- Modify: `docs/fork-ray-tracing.md`
- Modify only if needed: `crates/victory-gpu/src/hwrt.rs`,
  `pipeline.rs`, `shader_cache.rs`, and shader tests
- Create/update: `docs/superpowers/benchmarks/hardware-raytracing-baseline.md`

- [ ] Run `cargo test -p victory_shader`, `cargo test -p victory_gpu`,
  `cargo test -p victory_hle`, and `cargo check -p victory`.
- [ ] Run with `VICTORY_HW_RT` unset and confirm existing software behavior
  and default launcher settings are unchanged.
- [ ] Run with `VICTORY_HW_RT=1` on a DXR 1.1 device; confirm builds, lifted
  shader counts, fallback counts, and budget telemetry are present.
- [ ] Run on an unsupported-DXR configuration if available; confirm a clear
  diagnostic and software-path launch.
- [ ] Force a small `VICTORY_HW_RT_MB` budget; confirm accounting stays within
  the ceiling, unsafe/in-flight resources are not evicted, and rejected work
  uses the software fallback.
- [ ] Compare rendered output between software and DXR paths on the same
  repeatable scene. Investigate discrepancies before accepting the port.
- [ ] Repeat the 3840x2160 benchmark using Task 1's settings and report medians
  and variability for GPU frame time, working set, dedicated/shared memory,
  and build/trace breakdown.
- [ ] Update the ray-tracing documentation with supported hardware, opt-in
  configuration, fallback behavior, memory-budget semantics, known gaps, and
  only measured performance results.

## Self-Review Coverage

- Opt-in/capability fallback: Tasks 2 and 6.
- DXR acceleration-structure build, ownership, and safe retirement: Tasks 3
  and 4.
- Conservative shader lifting and software fallback: Task 5.
- Memory ceiling and category telemetry: Task 3, verified in Task 6.
- Image quality and repeatable 4K measurements: Tasks 1 and 6.
- Existing default behavior and unrelated worktree preservation: Global
  Constraints and Task 6.
