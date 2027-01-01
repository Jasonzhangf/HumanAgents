# UI Bundle (`--ui-only` Atomic Swap)

Plane 1 static presentation bundle consumed by `humanagent-mini`.

## Manifest Validation Rules for `--ui-only` Atomic Swap

1. `plugin.manifest.json` MUST parse as `mini_config::PluginManifest` with `transport: "declarative_bundle"`.
2. `entrypoint` (`dist/index.html`) MUST exist, be non-empty UTF-8 HTML, and contain `<html` and `</html>`.
3. Every local script/style asset referenced by `./` inside `dist/index.html` (e.g. `dist/app.js`) MUST exist inside the bundle directory before swapping `ui_root`.
4. Swap executes via atomic directory/pointer replacement (`write temp -> fsync -> rename`) without restarting the `humanagent-mini` daemon process.
5. `version` and `compat` SemVer range (`protocolMajor`, `protocolMinor`, `minKernelCompat`, `maxKernelCompat`) MUST remain compatible with the running kernel.
