# Hue developer tools

These are optional tools for working on the Hue repository. They live in a
separate Cargo package. Building or using the Hue compiler does not build or
install them.

From the repository root, list the source tools:

```sh
cargo run --manifest-path tools/Cargo.toml --bin hue-tools
```

Run a tool with `cargo run --manifest-path tools/Cargo.toml --bin TOOL -- --help`.
Each tool documents the external compilers or utilities it needs. Benchmarks
may still use C, C++ or Rust for comparison or need platform-specific tools.

Keep generated executables, fixtures, and release packages in ignored
`target/` directories or a scratch folder. Commit the source, not the outputs.
