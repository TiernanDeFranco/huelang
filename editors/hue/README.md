# Hue language support

VS Code sends the current `.hue` buffer to `hue highlight -`. The compiler lexer and recovering parser identify contextual keywords, declaration names, type positions, same-file constants and postcondition `result` references. This works on unsaved edits. Imported names get their syntactic roles where available. The command parses one file at a time and leaves package-wide symbol resolution to `hue check`. Your editor theme supplies the colors. Hue exposes separate `hueDirective` and `hueMacro` semantic token types so compile-time forms such as `#[forward]`, `#[abi(C)]`, and `#my_macro[...]` can be colored differently from functions, including ordinary compile-time calls such as `#function(...)`. The default GitHub dark HTML preview uses orange for directives, blue for macros, and violet for functions.

The portable TextMate grammar in `syntaxes/hue.tmLanguage.json` handles comments, literals and embedded C, and supplies basic highlighting wherever the compiler is unavailable. Other editors can use this grammar or consume the JSON spans from `hue highlight FILE`. The spans use zero-based UTF-16 offsets with an exclusive end.

In `impl<T> Event<T>::Quit { ... }`, the compiler highlighter marks `Quit` as a type. A same-file constructor expression such as `Event::Quit` highlights it as an enum member.

The repository's `docs/KEYWORDS.md` explains the language words and supplies the fallback grammar's keyword lists. After a keyword change, update that reference and run `npm run sync` from this directory. The compiler test compares the reference with the word lists used by the lexer, parser, and resolver. The editor tests exercise the fallback grammar, compiler spans, HTML rendering, and visibility and clause keywords in the standard library.

## Build and install

Build the compiler from the repository root with `cargo build --bin hue`. Run the remaining commands from this directory.

```powershell
npm ci
npm test
npx --yes @vscode/vsce@4.1.1 package --no-dependencies --allow-missing-repository --skip-license
code --install-extension hue-language-0.5.3.vsix
```

For parsed colors, use a Hue compiler with the `highlight` command. The extension checks `hue.compilerPath`, the packaged `bin/hue.exe` or `bin/hue`, and the system PATH in that order. For a Windows x64 VSIX with the compiler included, stage `hue.exe` in `bin/` before packaging with `--target win32-x64`.

Use `cargo run --manifest-path ../../tools/Cargo.toml --bin export_textmate -- Hue.tmLanguage` to export the XML grammar for an editor that accepts TextMate property lists.

## Render a snippet

Use the compiler and the TextMate grammar to render a self-contained HTML file with selectable code. The script uses `HUE_COMPILER`, the checkout's debug compiler, or Hue on PATH.

```powershell
npm run highlight -- ../../examples/modules_and_packages/deps/geometry/src/lib.hue geometry.html
```

Shiki also accepts the grammar as a language registration with `embeddedLangs: ['c']`. Load C alongside Hue when rendering files that use `trusted C`.
