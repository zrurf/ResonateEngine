# Resonate Engine

Resonate Engine is a modular game engine built on data-oriented design, pairing a native Rust core with a C# gameplay layer.

## Repository Contents

- A Rust workspace implementing the engine core and composable modules: schema-driven data, ECS, scene and runtime, events, input, assets, platform services, RHI, RenderGraph, presentation, and a Vulkan backend.
- C# contracts and sample assemblies under `src/sdk/`.
- Build and preview tools under `src/tools/`: the Builder, schema compiler, and smoke/preview harness.
- Builder project and package manifests at the repository root for building the workspace through the shared build pipeline.

## Requirements

- Rust 1.100.1 (pinned by `rust-toolchain.toml`)
- .NET SDK 11.0.101 (pinned by `global.json`, used for C# projects and Builder)
- MSVC or clang toolchain on Windows
- A Vulkan-capable driver for the real-window preview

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

Useful options include `--frames <count>`, `--pipeline-cache <path>`, and `--validation`.

## Repository Layout

- `src/common/`: foundational Rust crates shared by core, modules, sdk, and tools
- `src/core/`: engine core Rust crates and contracts (including RHI and its Vulkan backend)
- `src/modules/`: composable engine feature modules (currently `render/`; future feature modules such as audio, physics, and UI belong here)
- `src/sdk/`: C# contracts and sample projects
- `src/tools/`: Builder, schema compiler, and smoke/preview tools

See [AGENTS.md](AGENTS.md) for repository conventions.

## License

Apache License 2.0, see [LICENSE](LICENSE).
