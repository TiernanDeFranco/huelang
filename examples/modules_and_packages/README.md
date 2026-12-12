# Modules and packages

The application's `src/main.hue` calls its own `src/lib.hue` through `pkg::lib`. The library uses a grouped import and alias to call `geometry::lib`. Geometry imports `Vec2` from `src/vector.hue` and exposes it with `reexport Vec2;`. Its `unit` helper is package-visible and `zero` stays in its file.

The root `hue.toml` declares both packages. Hue infers `score_demo` as the default executable from `src/main.hue` and `geometry` as a library from `deps/geometry/src/lib.hue`. The proof in `main` uses the postconditions through both libraries.

```powershell
hue check examples/modules_and_packages --package score_demo
hue build examples/modules_and_packages --all
hue run examples/modules_and_packages
```
