# Hosted child process example

Build `helper.c` to `process-argv-helper.exe` on Windows with a compatible GNU C driver and `-municode`, or to the same filename on Linux/macOS (the suffix is only a fixture naming convention). Launch the Hue example from the directory containing that helper. The helper checks six arguments byte-for-byte (Windows uses wide Unicode argv), then exits 37. The parent also checks polling, repeated waits, missing executable, bare-name rejection and malformed packed arguments. No shell or PATH lookup is used.

The process handles have explicit acquire/borrow/release obligations; the audit is conditional on native OS interfaces and rejects unchecked code. The native tests compile the helper in a temporary directory and run both backends and profiles.
