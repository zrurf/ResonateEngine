# Resonate Engine

Resonate Engine is a modular game engine built on data-oriented design, pairing a native Rust core with a C# gameplay layer.

## Repository Contents

- A Rust workspace implementing the engine core and composable modules: schema-driven data, ECS, scene and runtime, events, input, platform services, RHI/RenderGraph/presentation with a Vulkan backend, and the `render` module (RenderExtract, Forward+/clustered lighting, GPU cluster build and visibility culling, indirect draws, directional CSM shadows with filtered PCF, HDR scene color with exposure/tonemap, metallic-roughness PBR with procedural environment fallback, FXAA spatial antialiasing, material/texture/mesh/shader runtime, and offscreen render-scale/dynamic-resolution + present blit).
- A unified asset pipeline: `.rasset` wrapper shell, content blobs/catalog, format/kind registries, `AssetService`, and cooked kinds for shaders, materials, raw meshes, raw textures, and PNG images.
- Embedding and platform wrappers under `src/sdk/`: stable C ABI/Android JNI embedding host, Kotlin Android wrapper, Rust Windows window wrapper, Swift iOS wrapper skeleton, C# contracts, and sample assemblies.
- Build and preview tools under `src/tools/`: the Builder (`Resonate.Builder`), unified cook worker (`resonate-cook`), schema compiler (`resonate-schemac`), offline Slang diagnostic compiler (`resonate-shaderc`), and smoke/preview/benchmark harness (`resonate-smoke`).
- Builder project and package manifests at the repository root for building the workspace through the shared build pipeline.

## Requirements

- Rust 1.100.1 (pinned by `rust-toolchain.toml`)
- .NET SDK 11.0.101 (pinned by `global.json`, used for C# projects and Builder)
- MSVC or clang toolchain on Windows
- A Vulkan-capable driver for the real-window preview
- `slangc` (Slang compiler; typically from the Vulkan SDK or `PATH`) for shader compilation/cooking and the source-based preview
- Android NDK 29.x (only when cross-compiling or packaging the Android preview)

## Build and Test

Build the workspace through the Builder:

```sh
dotnet run --project src/tools/builder -- check
dotnet run --project src/tools/builder -- plan
dotnet run --project src/tools/builder -- build
```

Direct Rust commands are available for development and tests:

```sh
cargo build --workspace
cargo test --workspace
cargo test --workspace --release
```

Use `cargo build -p <crate>` or `cargo test -p <crate>` when working on a single crate.

C# tests:

```sh
dotnet test src/sdk/contracts/tests/Resonate.Contracts.Tests/Resonate.Contracts.Tests.csproj
dotnet test src/tools/builder/tests/Resonate.Builder.Tests/Resonate.Builder.Tests.csproj
```

## Window Preview

```sh
cargo run --release -p resonate-smoke -- --window
```

Useful options include `--frames <count>`, `--width/--height <pixels>`, `--pipeline-cache <path>`, `--validation`, `--immediate`, `--render-scale <0.25..1.0>`, `--exposure <0..16>`, `--aa none|fxaa`, and `--dynamic-resolution` with `--target-fps <15..240>` / `--min-render-scale <0.25..1.0>`. The default forward path renders lighting into a half-float HDR scene target and resolves it with exposure + Khronos PBR Neutral tone mapping when the device and swapchain support it (otherwise it logs the reason and falls back to the LDR path). FXAA runs on the tone-mapped LDR result at render resolution before the present blit upscales it. Dynamic resolution adjusts only the internal render scale from GPU/CPU frame timing feedback while the swapchain and window/desktop resolution stay unchanged. A render scale below `1.0` renders the scene into an offscreen viewport-sized color target and blits it to the full-resolution present target.

The Android preview is packaged as a thin wrapper Activity over `libresonate_smoke.so` with cooked content under `assets/content/` (see `src/tools/smoke/android/` and `src/sdk/wrapper/android/`).

## Repository Layout

- `src/common/`: foundational Rust crates shared by core, modules, sdk, and tools (`diagnostics`, `math`, `memory`, `platform`, `task`)
- `src/core/`: engine core Rust crates and contracts (`abi`, `assets`, `clr`, `ecs`, `events`, `input`, `rhi`, `rhi-vulkan`, `runtime`, `scene`, `schemas`, `vma-sys`)
- `src/modules/`: composable engine feature modules (currently `render/`; future feature modules such as audio, physics, and UI belong here)
- `src/sdk/`: `contracts/` (C# contracts), `embedding/` (C ABI/Android JNI host), `wrapper/` (Android Kotlin, Windows Rust, iOS Swift package), and `samples/`
- `src/tools/`: `builder/`, `cook/`, `schemac/`, `shaderc/`, and `smoke/` (preview/benchmark harness)

See [AGENTS.md](AGENTS.md) for repository conventions.

## License

Apache License 2.0, see [LICENSE](LICENSE).
