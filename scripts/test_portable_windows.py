"""Test the actual Hue Windows ZIP with only Windows directories on PATH."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZipFile


def run(arguments, cwd, env, expected=0):
    result = subprocess.run(arguments, cwd=cwd, env=env, capture_output=True,
                            text=True, encoding="utf-8", errors="replace", timeout=60)
    if result.returncode != expected:
        raise RuntimeError(f"{arguments}: exit {result.returncode}, expected {expected}\n"
                           f"{result.stdout}{result.stderr}")
    return result.stdout


def check_modules(hue, work, env):
    project = work / "modules"
    dependency = project / "deps" / "values"
    entry = project / "src" / "cli" / "main.hue"
    entry.parent.mkdir(parents=True)
    dependency.mkdir(parents=True)
    (project / "hue.toml").write_text("""name = "modules"
version = "0.1.0"

[packages]
app = { path = ".", source_root = "src", entry = "src/cli/main.hue", deps = ["values"] }
values = "deps/values"
""", encoding="utf-8")
    (dependency / "lib.hue").write_text("export use numbers::ANSWER;\n", encoding="utf-8")
    (dependency / "numbers.hue").write_text("export const ANSWER: i32 = 42;\n", encoding="utf-8")
    (project / "src" / "expectation.hue").write_text("pkg const EXPECTED: i32 = 42;\n", encoding="utf-8")
    entry.write_text("""use values::lib::ANSWER;
use pkg::expectation::EXPECTED;
fn main() -> i32 { if ANSWER == EXPECTED { 0 } else { 1 } }
""", encoding="utf-8")

    run([hue, "lock", project], work, env)
    executable = work / "modules.exe"
    run([hue, "build", project, "--locked", "--backend", "cranelift", "--out", executable], work, env)
    run([executable], work, env)
    entry.write_text("use values::ANSWER;\nfn main() {}\n", encoding="utf-8")
    result = json.loads(run([hue, "check", project, "--locked", "--json"], work, env, expected=1))
    if not any(item["code"] == "HUE-R004" for item in result["diagnostics"]):
        raise RuntimeError("Package imports must include their filesystem module path")
    print("modules: verified and ran a locked package with file-qualified imports")


def smoke(archive, alternate_linker=None):
    windows = Path(os.environ["SystemRoot"])
    env = {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "TEMP", "TMP")
           if key in os.environ}
    env["PATH"] = os.pathsep.join((str(windows / "System32"), str(windows)))
    # Ambient development settings must not override a portable installation.
    env["HUE_CC"] = "missing-tool.exe"
    env["HUE_STD_PATH"] = str(windows / "missing-hue-std")
    env["CCC_OVERRIDE_OPTIONS"] = "+--missing-compiler-option"
    with tempfile.TemporaryDirectory(prefix="Hue offline test ") as temporary:
        sandbox = Path(temporary)
        install = sandbox / "portable Hue"
        work = sandbox / "user project"
        work.mkdir()
        with ZipFile(archive) as package:
            package.extractall(install)
        hue = install / "hue.exe"
        hello = work / "hello.exe"
        run([hue, "build", install / "examples" / "hello", "--out", hello], work, env)
        run([hello], work, env)
        print("quick start: built and ran the example shipped in the ZIP")
        check_modules(hue, work, env)
        for example in ("file_io", "binary_io", "compression", "packed_animation"):
            executable = work / f"{example}.exe"
            run([hue, "build", install / "examples" / example, "--backend", "cranelift",
                 "--out", executable], work, env)
            run([executable], work, env)
        print("asset I/O: shipped file, binary, compression and animation examples built and ran")
        for example in ("ffi_round_trip", "ffi_windows"):
            executable = work / f"{example}.exe"
            run([hue, "build", install / "examples" / example, "--backend", "cranelift",
                 "--out", executable], work, env)
            run([executable], work, env)
        print("FFI: shipped C callback, Hue export and Windows DLL examples built and ran")
        main = work / "main.hue"
        main.write_text("""use std::array::get_i32;
fn main() -> i32 {
    let values = [7, 11, 19];
    let result = get_i32(&values, 1);
    #assert result == 11;
    if result == 11 { 0 } else { 1 }
}
""", encoding="utf-8")
        std = install / "std" / "src" / "lib.hue"
        run([hue, "check", main], work, env)
        for profile, flags in (("dev", []), ("release", ["--release"])):
            output = work / f"{profile}.exe"
            result = json.loads(run([hue, "build", main, "--out", output, "--json", *flags], work, env))
            if result["native"]["toolchain"] != "bundled":
                raise RuntimeError("Portable build did not select the bundled toolchain")
            run([output], work, env)
            print(f"{profile}: built and ran {output.stat().st_size:,}-byte executable")

        relocated_tools = work / "relocated tools"
        relocated_tools.mkdir()
        relocated_linker = relocated_tools / "ld.lld.exe"
        shutil.copyfile(install / "libexec" / "llvm-mingw" / "bin" / "ld.lld.exe", relocated_linker)
        linkers = [relocated_linker.relative_to(work)]
        if alternate_linker is not None:
            linkers.append(alternate_linker.resolve(strict=True))
        output = work / "alternate.exe"
        for linker in linkers:
            result = json.loads(run([hue, "build", main, "--out", output, "--json", "--linker", linker], work, env))
            expected = (work / linker).resolve()
            if Path(result["native"]["linker"]).resolve() != expected:
                raise RuntimeError(f"Portable build did not select {expected}")
            run([output], work, env)
            print(f"linker override: built and ran via {linker}")

        published = output.read_bytes()
        broken_linker = relocated_tools / "broken-linker.exe"
        broken_linker.write_bytes(b"not a Windows executable")
        failed = json.loads(run([hue, "build", main, "--out", output, "--json", "--linker", broken_linker],
                                work, env, expected=1))
        if (not any(item["code"] == "HUE-B006" and "link" in item["message"]
                    for item in failed["diagnostics"]) or output.read_bytes() != published):
            raise RuntimeError("A failing linker must report a link error and preserve the previous executable")
        print("link failure: preserved the previous executable")

        scratch = work / ".hue-native" / "run-1-1"
        scratch.mkdir()
        threatened_linker = scratch / "program.exe"
        shutil.copyfile(relocated_linker, threatened_linker)
        failed = json.loads(run([hue, "build", main, "--out", output, "--json", "--linker", threatened_linker],
                                work, env, expected=1))
        if (not any(item["code"] == "HUE-B006" and "workspace" in item["message"]
                    for item in failed["diagnostics"]) or not threatened_linker.is_file()):
            raise RuntimeError("The build must reject a linker in scratch before reclaiming that directory")
        print("linker isolation: rejected linker in scratch before cleanup")

        header = work / "sample.h"
        header.write_text("#include <stddef.h>\nint read_count(size_t count);\n", encoding="utf-8")
        bindings = json.loads(run([hue, "bindgen", header, "--json"], work, env))
        if "export ffi @fn read_count(" not in bindings["source"]:
            raise RuntimeError("Portable bindgen did not produce the expected FFI declaration")
        print("bindgen: parsed a header with bundled platform headers")

        std.rename(std.with_suffix(".test-missing"))
        result = json.loads(run([hue, "check", main, "--json"], work, env, expected=1))
        if not any("bundled standard library is missing" in item["message"]
                   for item in result["diagnostics"]):
            raise RuntimeError("Missing std did not produce an installation error")
        print("std: an incomplete package failed without taking std from the source tree")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--alternate-linker", type=Path, help="also test this compatible linker")
    args = parser.parse_args()
    smoke(args.archive, args.alternate_linker)
