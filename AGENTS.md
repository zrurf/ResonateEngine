# Repository Conventions

## Directory Structure

`src/` has five top-level directories:

- `src/common/`: foundational Rust crates shared by core, modules, sdk, and tools (`diagnostics/`, `math/`, `memory/`, `platform/`, `task/`).
- `src/core/`: engine core Rust crates and contracts (`abi/`, `assets/`, `clr/`, `ecs/`, `events/`, `input/`, `rhi/`, `rhi-vulkan/`, `runtime/`, `scene/`, `schemas/`, `vma-sys/`).
- `src/modules/`: composable engine feature modules (`render/`; future feature modules such as `audio/`, `physics/`, and `ui/` belong here).
- `src/sdk/`: stable embedding host (`embedding/`), C# runtime contracts (`contracts/`), platform wrappers (`wrapper/android/`, `wrapper/windows/`, `wrapper/ios/`), and sample projects (`samples/`).
- `src/tools/`: CLI and build tools (`builder/`, `cook/`, `schemac/`, `shaderc/`, `smoke/`).

Rules:

- Directories directly under `src/` contain only second-level directories, never files.
- Every second-level directory corresponds to one module, tool, project, or sample.
- Directory naming has two forms. Container directories whose children are multiple independent units of the same kind use plural names, such as `tools/` and `samples/`. Unit directories that represent a module, domain, or product use singular names or proper names, such as `platform/`, `render/`, and `builder/`. Abbreviations, uncountable nouns, and gerunds keep their form, such as `sdk/` and `ecs/`.
- Rust crates live directly inside their unit directory: `<unit>/Cargo.toml` plus `<unit>/src/`. Package names use `resonate-<unit>` (for example `resonate-ecs`, `resonate-schemac`).
- C# library and tool projects live directly inside their unit directory and use project and assembly names `Resonate.<Module>` (for example `Resonate.Contracts`, `Resonate.Builder`); namespaces match project names. Test projects live under `<unit>/tests/<Project>.Tests/`, and sample projects live under `src/sdk/samples/<name>/`.
- Sample projects under `src/sdk/samples/<name>/` build independently and are not members of the Rust workspace.
- Dependency direction must be acyclic: `common/*` must not depend on `core/*`, `modules/*`, `sdk/*`, or `tools/*`; `core/*` may depend on `common/*` and other `core/*`; `modules/*` may depend on `common/*`, `core/*`, and other `modules/*`; `tools/*` may depend on `common/*`, `core/*`, and `modules/*`. `core/*` and `common/*` must not depend on `modules/*`, and Rust code must not depend on C#. C# accesses Rust only through the stable native ABI and `Resonate.Contracts`.
- Place stable engine contracts and shared services in `src/core/` (including the RHI contract and native graphics backends); place composable gameplay/engine feature layers in `src/modules/` so core never depends on them.
- Platform wrappers live under `src/sdk/wrapper/<platform>`; cross-language host boundaries use the stable C ABI in `src/sdk/embedding/`.
- Before adding a top-level or second-level directory, confirm where the responsibility belongs; do not put unrelated content into an existing directory.

## Asset Sources

`assets/` at the repository root is the only source of engine, editor, and sample asset sources.
`src/**` must not contain asset sources or cooked copies.

- `assets/engine/`: engine default shaders, materials, and reference content, catalogued by `engine.assets.json`.
- `assets/editor/`: editor-only sources, cooked into a separate catalog and never shipped with runtime content.
- `assets/samples/<name>/`: sample or project content, catalogued by `<name>.assets.json`; it may override engine asset ids because it mounts at a higher priority.
- Manifests are `<catalog>.assets.json` with `"schema": 1`; `dotnet run --project src/tools/builder -- assets cook-all` cooks all of them into one content root.
- Runtime code reads cooked catalogs through `AssetService`; only development source mode may embed `assets/` via `include_str!`/`include_bytes!`.
- See [assets/README.md](assets/README.md) for layout, commands, embedded fallback flags, and loading rules.

## Cargo Workspace Conventions

- All workspace members are declared in the root `Cargo.toml`.
- Internal crates are declared once under root `[workspace.dependencies]` with their paths, and member manifests reference them with `crate-name.workspace = true`; do not repeat internal path dependencies in member manifests.
- In each dependency section of a `Cargo.toml`, list internal crates first in alphabetical order, leave one blank line, then list third-party dependencies in alphabetical order.
- Third-party dependencies shared across crates use root `[workspace.dependencies]`; member manifests inherit them with `.workspace = true`.
- Use the pinned Rust toolchain in `rust-toolchain.toml`.

## Third-Party Code and Dependencies

- Prefer mature libraries over hand-written infrastructure. Before implementing non-trivial parsing, serialization, CLI handling, scheduling, math, compression, crypto, or similar functionality from scratch, check whether a reliable, actively maintained library already covers it, and evaluate adoption cost versus maintenance risk of owning that code.
- Third-party dependencies are introduced only from the approved list and only when the maintainer is reliable and active. Prefer official crates and official bindings over small personal wrappers.
- Use pinned versions or exact git tags/revisions in dependency declarations; dependency versions are locked (`Cargo.lock`, NuGet lock files) and committed.
- Additions outside the approved list require confirmation. If it is unclear whether an existing library is worth adopting versus writing it in-house, ask the maintainer instead of deciding silently.
- Keep third-party types out of engine contracts, storage layouts, and ABI boundaries; wrap or adapt them behind engine-owned interfaces where the architecture requires it.

## File Placement

- Generated files belong only in the repository's ignored generated-output directory (under the ignored build root configured by `.gitignore`); do not hand-edit them or mix them into source directories. C# build intermediates follow the ignored paths configured by `Directory.Build.props`.
- Temporary files, experiment scripts, and drafts belong in the repository's ignored temporary-output directory, not in the repository root or module directories.
- Do not create one-off scripts, temporary directories, or miscellaneous files in the repository root.
- Keep only checked-in project content, configuration, lock files, and repository documentation in version-controlled paths.

## Code and Documentation

- Follow the repository formatting configurations: `rustfmt.toml` for Rust and `.editorconfig` for all text files.
- Rust uses the pinned toolchain in `rust-toolchain.toml`; run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` before finishing a change. Also run `cargo test --workspace --release` for changes that affect release behavior.
- C# uses the pinned SDK in `global.json`. Run the Contracts and Builder test projects after C# changes.
- Keep documentation aligned with the code and manifests that are present in the repository.
- Keep unpublished format/ABI/protocol versions at `1`; only bump after an explicit release makes an incompatible change (see the versioning convention). Internal iterations must not silently increment versions.
- For rendering performance work, preserve the frame-timing, dynamic-resolution, and offscreen present-blit hooks; prefer measured, targeted changes over premature micro-optimization. Record known performance gaps and follow-up directions in the implementation notes.
