# Asset Sources

`assets/` is the single source root for engine, sample, and editor asset sources. Cooked output
never lives here; it is written under `.build/`.

## Layout

```
assets/
  engine/            # engine defaults shipped with the runtime
    engine.assets.json
    shaders/
    materials/
  editor/            # editor-only sources (not packaged into runtime content)
  samples/
    preview/         # preview/demo content owned by sample projects
      preview.assets.json
```

Ownership rules:

- Engine defaults (default shaders, default material, future reference textures) belong in
  `assets/engine/` and are catalogued by `engine.assets.json`.
- Editor-only sources belong in `assets/editor/` and must not be referenced by runtime manifests.
  Builder cooks them into a separate catalog when an editor manifest exists.
- Sample or project content belongs in `assets/samples/<name>/`; a sample never overwrites engine
  defaults. Runtime catalogs are mounted with the engine catalog at a lower priority, so project
  content can override an engine asset id on purpose.
- Runtime code must never read `assets/` or `src/**` paths. Source mode embeds the engine and
  preview sources through `include_str!`/`include_bytes!` for development builds; packaged builds
  read cooked catalogs through `AssetService`.

## Manifests

Each manifest is a JSON file named `<catalog>.assets.json` with `"schema": 1` and a `"jobs"` array.
Job paths are relative to the repository root. A job may set `"embedded": true` to join the minimal
built-in fallback set; `assets embed` cooks those jobs (plus their dependency closure) into a small
catalog that a runtime can mount from memory.

Catalogs are derived from the manifest name: `engine.assets.json` -> `engine.rscat`,
`preview.assets.json` -> `preview.rscat`.

## Commands

```sh
# Cook every manifest under assets/ into one shared content root (engine.rscat + preview.rscat).
dotnet run --project src/tools/builder -- assets cook-all --worker target/debug/resonate-cook

# Cook one manifest (legacy, single-catalog entry point).
dotnet run --project src/tools/builder -- assets cook --manifest assets/engine/engine.assets.json

# Cook the minimal embedded fallback subset into .build/embedded.
dotnet run --project src/tools/builder -- assets embed --worker target/debug/resonate-cook
```

`assets cook-all` discovers `assets/**/*.assets.json` in ordinal order, so engine, sample, and
editor manifests are all cooked without extra configuration. Use repeated `--manifest` arguments to
restrict a run. `assets embed` accepts repeated `--job <id>` to override the `"embedded"` flags.

## Runtime Loading

- Source preview: `resonate-smoke --window` embeds `assets/engine/**` and `assets/samples/preview/**`
  at compile time.
- Cooked preview (desktop and Android): `resonate-smoke --window --content-dir <content-root>` mounts
  `engine.rscat` at priority `0` and `preview.rscat` at priority `1`.

Generated artifacts (`*.rasset`, `*.rscat`, `blobs/`) are build outputs and must not be committed
to `assets/` or `src/`.
