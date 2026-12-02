# Optional hardware ray tracing and memory controls

**Status:** design for review
**Date:** 2026-12-01

## Context

This checkout currently translates the title's BVH builder and software ray
traversal. The handoff notes about 40 ms/frame of builder and trace overhead in
one workload, but those timings are not a current, repeatable 4K baseline.
The checkout already has memory-by-address page limits and
`VICTORY_MEMORY_CARD_MB`; these must be audited and reused rather than
duplicated. It does not currently contain the reference fork's `hwrt.rs` or
shader `RayQuery` lowering.

The reference repository is an implementation guide, not proof that its
performance or compatibility claims transfer to this fork. The target is to
reduce ray-tracing work and bound its memory cost, especially at 4K, without
silently changing the default rendering path or claiming unmeasured wins.

## Goals

- Add an **opt-in** DXR 1.1 acceleration-structure and traversal path, gated on
  the required device and shader capabilities.
- Keep the existing software builder/traversal as the default and as the
  compatibility fallback.
- Bound and report memory attributable to hardware ray tracing, including
  acceleration structures, scratch/build temporaries, and relevant staging.
- Preserve image behavior by default; any quality/performance tradeoff must be
  a separately named, explicit option.
- Establish repeatable 4K performance and memory measurements before and
  after each optimization.

## Non-goals

- Do not remove or rewrite the existing software path.
- Do not adopt file-backed CPU mirrors or broad memory-manager rewrites in the
  first implementation.
- Do not change resolution, ray count, shading quality, or other title
  settings automatically.
- Do not treat the reference fork's reported frame times as results for this
  checkout.

## Approaches considered

1. **Optimize software traversal only.** Lowest compatibility risk, but it
   leaves the dominant per-ray traversal on compute and does not use the
   reference's main optimization.
2. **Port the reference's optional DXR path and retain software fallback
   (recommended).** Highest implementation effort, but it directly targets
   traversal cost while allowing unsupported devices and failed DXR setup to
   keep using the current path.
3. **Replace the software path with mandatory DXR.** Rejected because it
   breaks compatibility and makes a hardware or translation regression fatal.

## Design

### Opt-in and fallback

- Add `VICTORY_HW_RT=1`, off by default. When unset or `0`, behavior remains on
  the current software path.
- During initialization, check for the required D3D12 ray-tracing interfaces,
  DXR tier, and shader features. If unavailable, emit one clear diagnostic and
  use the existing software path.
- Keep the existing builder switch semantics explicit: hardware RT and the
  title's translated builder must not both produce competing structures.
  When hardware RT is active, suppress the software builder only after the
  hardware path has successfully initialized.
- Translate eligible traversal loops to DXR `RayQuery`; if a shader cannot be
  safely lifted, compile/use its existing software traversal form. Preserve
  diagnostics for lifted, partially lifted, and software-fallback shaders.
- If hardware initialization or a required allocation/build fails, do not
  submit partially valid acceleration structures. Disable the hardware path
  safely and use the software path for work that has not already been
  submitted. Device removal remains a surfaced device failure, not a promise
  that fallback can recover a lost device.

### Acceleration structures and ownership

- Port the reference's host-side BLAS/TLAS construction, update/refit, and
  title-address-to-DXR-instance remapping only after mapping its assumptions to
  this fork's current structure parsing and memory ownership.
- Tie each DXR allocation to the lifetime/version of the title structure it
  represents. Refit only when the structure type and update flags permit it;
  otherwise rebuild.
- Reuse scratch allocations where D3D12 lifetime rules permit. Do not recycle
  an allocation until its last GPU use has completed.
- Keep structure parsing/building and shader traversal behind small internal
  interfaces so the software path remains independently usable.

### Memory budget and reporting

- Audit current page/arena limits and `VICTORY_MEMORY_CARD_MB` accounting
  before adding controls. Existing address-backed memory and DXR acceleration
  structures are distinct categories and must not be double-counted.
- Add an explicit hardware-RT memory ceiling, configured by
  `VICTORY_HW_RT_MB`. It covers live DXR acceleration structures and reserved
  build scratch; temporary allocations count while reserved. The initial
  default is **2048 MiB**, subject to validation against measured title
  workloads before release.
- Track bytes by category (BLAS, TLAS, scratch/temporary, and CPU staging) and
  report current and peak values in diagnostics. Clearly label device-local
  memory separately from process/system RAM; a VRAM cap alone does not claim
  to cap all process RAM.
- Before exceeding the configured ceiling, evict only structures that are
  not referenced by in-flight GPU work and can be reconstructed from current
  title memory. If the required live set still cannot fit, refuse the new DXR
  allocation and use the existing software path for that structure/work
  instead of exceeding the ceiling.
- Do not silently evict or downgrade active structures. Log budget pressure,
  evictions, and fallback counts with enough context to diagnose recurring
  rebuilds.

### Performance and quality measurement

- Add or document a repeatable benchmark procedure for the same scene,
  resolution (including 3840x2160), camera path, warm-up, capture duration,
  GPU/driver, and game settings.
- Record GPU frame time and its ray-tracing/build breakdown, process working
  set/peak RAM, dedicated and shared GPU memory, and image comparison against
  the software path.
- Compare at least: software baseline, DXR opt-in, and DXR under memory
  pressure. Report medians and variability across repeated runs.
- Do not make a performance claim unless the same workload and measurement
  method demonstrate it. A budget-triggered fallback is a memory-safety
  behavior, not a performance optimization.

## Compatibility and failure behavior

- The default configuration must preserve existing software behavior.
- DXR 1.1-capable devices may opt in; unsupported devices must continue to
  launch through software traversal.
- Shader translation refusal, missing acceleration structures, and budget
  exhaustion must be observable and must not leave the title with partially
  built or stale GPU structures.
- Existing replay, launcher, and unrelated working-tree changes are outside
  this design and must not be modified as part of implementation.

## Validation

- Unit tests for capability gating, memory-budget arithmetic, accounting
  release, safe eviction eligibility, and fallback decisions.
- Shader tests proving both successful `RayQuery` lifting and software
  fallback for unsupported traversal shapes.
- GPU smoke tests for DXR initialization, static build, dynamic refit/rebuild,
  instance remapping, and teardown with in-flight work.
- Compatibility runs with the option off, on a DXR-capable device, and on a
  device/path where DXR is unavailable.
- A repeated 4K benchmark and image comparison as described above. If no
  suitable GPU/device run is available, report that limitation and do not
  assert a speedup.

## Rollout

Keep the path opt-in until correctness, memory accounting, fallback behavior,
and measurements are verified on the target workload. Do not change the
launcher default as part of the initial implementation. Launcher exposure can
be considered later without changing the environment-variable contract.
