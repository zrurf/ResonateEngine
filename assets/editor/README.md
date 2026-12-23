# Editor Assets

This directory holds asset sources that only the editor consumes: editor icons, gizmo meshes,
thumbnail environments, and preview-only materials.

Rules:

- Editor manifests use the same `<catalog>.assets.json` format and are discovered by
  `assets cook-all` when present.
- Nothing here may be referenced by runtime manifests under `assets/engine/` or
  `assets/samples/`.
- Cooked editor content goes to a separate catalog (for example `editor.rscat`) and is never
  shipped with runtime content.
- Keep editor-only textures small; prefer procedural or shared engine assets when possible.
