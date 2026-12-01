# Foxhound DXR Fork - Release v0.9.0-dxr

## Overview
This release adds **DirectX 12 Ray Tracing (DXR) support** to Foxhound via a hybrid approach:
- BVH structures built on GPU using the title's own compute shaders (translated from XboxBvhBuilder.dll)
- Ray traversal emulated in DXIL via `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` hardware instructions
- Full integration with the launcher UI

## What's New

### Launcher Features
- **Ray tracing toggle** (On/Off)
  - **On**: Enables real DXR ray tracing (`VICTORY_BVH_BUILDER=1`, `VICTORY_AMBIENT=0`)
  - **Off**: Falls back to ambient occlusion estimate with quality presets
- **Ray tracing quality** (when DXR is Off): Off / Low / Mid / High / Ultra
  - Maps to `VICTORY_AMBIENT` values: 0 / 0.3 / 0.5 / 0.8 / 1.0

### Core Ray Tracing Implementation
- ✅ All 52 BVH builder compute programs translate successfully
- ✅ 53 builder pipelines created (all-or-none rule enforced)
- ✅ 59/64 trace programs translate + irradiance cache
- ✅ Title memory system: 64 KiB pages, directory, fault tracking
- ✅ Dynamic structure overlap fix: size-asking dispatches execute synchronously
- ✅ GPU hang detection: 100ms timeout + `GetDeviceRemovedReason()` checks
- ✅ Lane timeout reduced: 1ms → 16ms (less CPU spinning)
- ✅ All 1,112 tests pass

## Known Issues (Work in Progress)

1. **Dynamic structure overlap** - Partially fixed. Still: 8/65 structures good in light-10, 48/275 in light-15
2. **Capture replay GPU hang** - Replays hang GPU (different code path than main submission). See `crates/victory-gpu/src/replay/play.rs`
3. **Shadow-mask trace programs** - 5 programs don't translate (need host-side RootIndexedView address table)
4. **BVH builder performance** - ~40ms extra GPU/frame. `CopyForBVHUpdate` 13.3ms in 63 dispatches
5. **Page faults** - 90/frame (was 2,500), reads return 0, stores dropped

## Installation

### From Release Package
1. Download `foxhound-windows-x64.zip` from this release
2. Unpack anywhere
3. Run `Foxhound.exe`
4. Select your game folder when prompted
5. Enable "Ray tracing: On" in the launcher settings
6. Press Play

### Build from Source
```powershell
git clone https://github.com/afredas/DXR-mdxt-foxbased
cd DXR-mdxt-foxbased
.\scripts\build-launcher.ps1 -Package
```
Output: `target\foxhound-windows-x64\Foxhound.exe`

## Requirements
- Windows 10/11
- NVIDIA RTX GPU (for DLSS/Frame Gen) or any DXR-capable GPU
- .NET Framework 4.8 (for launcher)
- Legally obtained copy of the title

## Environment Variables for Debugging
| Variable | Description |
|----------|-------------|
| `VICTORY_BVH_BUILDER=1` | Enable builder stages |
| `VICTORY_AMBIENT=<0-1>` | Ambient estimate share |
| `VICTORY_BVH_TRACE=1` | Log structure sizes, copies |
| `VICTORY_BVH_BOUNDS=1` | Bound builder accesses |
| `VICTORY_BVH_QUARANTINE=1` | Keep builder stores off title memory |
| `VICTORY_MEMORY_DUMP=<path>` | Dump arenas to folder |

## Architecture
- **victory-gpu**: DirectX 12 translation layer, builder dispatch, async submission
- **victory-shader**: Shader translation (console → DXIL), BVH reference, instruction lowering
- **launcher**: C# WinForms UI, settings persistence, process launch

## Next Steps (Roadmap)
1. Fix capture replay GPU hang (Item 2)
2. Implement shadow-mask trace programs via RootIndexedView (Item 3)
3. Optimize BVH builder performance + full structure caching (Item 4)
4. Hybrid DXR: Host-side BVH build + native DXR traversal

## Credits
Based on [VIctory](https://github.com/Marvisak/VIctory) by Marvisak.
Fork: [readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound)
DXR Fork: [afredas/DXR-mdxt-foxbased](https://github.com/afredas/DXR-mdxt-foxbased)