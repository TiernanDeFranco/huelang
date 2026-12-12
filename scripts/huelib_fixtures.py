"""Build real C ABI fixtures for Hue's three-target library tests on Windows.

Use a fresh output directory. Requires MinGW x64, WSL cc/ar/clang and
LLVM tools (including an LLD with Darwin support). No Apple SDK is needed
for this freestanding fixture. Runs Windows and Linux callers; macOS callers
are linked and inspected only. No installers or downloads are invoked.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess


HEADER = """#ifndef HUE_SCORE_H
#define HUE_SCORE_H
#include <stdint.h>
int32_t score(int32_t n);
#endif
"""
LIBRARY = """#include "score.h"
#ifdef _WIN32
__declspec(dllexport)
#endif
int32_t score(int32_t n) { return n; }
"""
CALLER = """#include "score.h"
int main(void) {
    const int32_t inputs[] = {0, 42, -13, INT32_MAX, INT32_MIN};
    for (int i = 0; i < 5; i++) {
        if (score(inputs[i]) != inputs[i]) return i + 1;
    }
    return 0;
}
"""


def rust_tools():
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    return Path(sysroot) / "lib/rustlib/x86_64-pc-windows-msvc/bin"


def build(root, options):
    cc = shutil.which(options.mingw_cc)
    if not cc:
        raise RuntimeError("Expected a MinGW x64 C compiler")
    tools = (options.llvm_bin or rust_tools()).resolve()
    env = os.environ.copy()
    env["PATH"] = str(Path(cc).parent) + os.pathsep + env["PATH"]
    wsl = ["wsl"]
    if options.distro:
        wsl.extend(["-d", options.distro])
    wsl.extend(["--cd", str(root), "--exec"])
    if options.wsl_bin:
        wsl.extend(["env", f"PATH={options.wsl_bin}:/usr/bin:/bin"])

    def run(*args):
        return subprocess.run(args, cwd=root, env=env, text=True, check=True,
                              stdout=subprocess.PIPE, timeout=90).stdout

    root.mkdir(parents=True, exist_ok=False)
    for host in ("windows", "linux", "macos"):
        for kind in ("static", "dynamic"):
            (root / host / kind).mkdir(parents=True)
    for filename, source in (("score.h", HEADER), ("score.c", LIBRARY), ("call.c", CALLER)):
        (root / filename).write_text(source, encoding="utf-8", newline="\n")

    run(cc, "-O2", "-c", "score.c", "-o", "win.o")
    run(tools / "llvm-ar.exe", "rcs", "windows/static/score.lib", "win.o")
    run(cc, "-shared", "win.o", "-o", "windows/dynamic/score.dll",
        "-Wl,--out-implib,windows/dynamic/score.lib")
    for kind in ("static", "dynamic"):
        out = root / "windows" / kind / "check.exe"
        run(cc, "call.c", f"windows/{kind}/score.lib", "-o", out)
        run(out)
        print(f"windows-x64 {kind}: 5 calls passed")

    run(*wsl, "cc", "-O2", "-fPIC", "-c", "score.c", "-o", "linux.o")
    run(*wsl, "ar", "rcs", "linux/static/libscore.a", "linux.o")
    run(*wsl, "cc", "-shared", "linux.o", "-o", "linux/dynamic/libscore.so",
        "-Wl,-soname,libscore.so")
    run(*wsl, "cc", "call.c", "linux/static/libscore.a", "-o", "linux/static/check")
    run(*wsl, "cc", "call.c", "-Llinux/dynamic", "-lscore", "-Wl,-rpath,$ORIGIN",
        "-o", "linux/dynamic/check")
    for kind in ("static", "dynamic"):
        run(*wsl, f"./linux/{kind}/check")
        print(f"linux-x64 {kind}: 5 calls passed in WSL")

    for stem in ("score", "call"):
        run(*wsl, "clang", "--target=arm64-apple-macos11", "-ffreestanding",
            "-fno-stack-protector", "-O2", "-c", f"{stem}.c", "-o", f"mac-{stem}.o")
    ld = [tools / "rust-lld.exe", "-flavor", "darwin", "-arch", "arm64"]
    run(tools / "llvm-ar.exe", "--format=darwin", "rcs", "macos/static/libscore.a",
        "mac-score.o")
    run(*ld, "-platform_version", "macos", "11.0", "11.0", "-dylib", "-install_name",
        "@rpath/libscore.dylib", "-o", "macos/dynamic/libscore.dylib", "mac-score.o")
    # Eager chained binds avoid a dependency on the SDK's lazy dyld binder.
    for kind, suffix in (("static", "a"), ("dynamic", "dylib")):
        exe = f"macos/{kind}/check"
        run(*ld, "-platform_version", "macos", "12.0", "12.0", "-fixup_chains",
            "-e", "_main", "-o", exe, "mac-call.o", f"macos/{kind}/libscore.{suffix}",
            "-rpath", "@executable_path")
        libraries = run(tools / "llvm-objdump.exe", "--macho", "--dylibs-used", exe)
        symbols = run(tools / "llvm-nm.exe", exe)
        if ("@rpath/libscore.dylib" in libraries) != (kind == "dynamic"):
            raise RuntimeError(f"Unexpected Mach-O dependencies: {libraries}")
        if ("U _score" if kind == "dynamic" else "T _score") not in symbols:
            raise RuntimeError(f"Unexpected Mach-O symbols: {symbols}")
        print(f"macos-arm64 {kind}: linked and inspected, not executed")


def check_packages(root, hue):
    """Round-trip real binaries without requiring a macOS execution host."""
    def command(*args, reject=False):
        result = subprocess.run([hue, "lib", *args], cwd=root, text=True, timeout=90,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if (result.returncode == 0) == reject or "panicked at" in result.stdout:
            raise RuntimeError(f"{args}: exit {result.returncode}: {result.stdout}")
        return result.stdout

    for kind in ("static", "dynamic"):
        dynamic = kind == "dynamic"
        payloads = {
            "windows-x64": [f"windows/{kind}/score.lib"],
            "linux-x64": [f"linux/{kind}/libscore." + ("so" if dynamic else "a")],
            "macos-arm64": [f"macos/{kind}/libscore." + ("dylib" if dynamic else "a")],
        }
        if dynamic:
            payloads["windows-x64"].insert(0, "windows/dynamic/score.dll")
        args = ["pack", "score", "--kind", kind, "--header", "score.h",
                "--windows", payloads["windows-x64"][0],
                "--linux", payloads["linux-x64"][0],
                "--macos", payloads["macos-arm64"][0]]
        if dynamic:
            args.extend(["--import-lib", payloads["windows-x64"][1]])

        package = root / f"{kind}.huelib"
        command(*args, "--out", package)
        data = package.read_bytes()
        repeat = root / f"{kind}-again.huelib"
        command(*args, "--out", repeat)
        if data != repeat.read_bytes():
            raise RuntimeError("Non-deterministic package")
        info = json.loads(command("inspect", package, "--json"))
        if (info["name"] != "score" or info["kind"] != kind
                or info["header"] != HEADER or set(info["targets"]) != set(payloads)):
            raise RuntimeError(f"Incorrect package information: {info}")
        for target, files in payloads.items():
            out = root / f"{kind}-{target}"
            command("extract", package, "--target", target, "--out", out)
            extracted = {p.name: p.read_bytes() for p in out.iterdir()}
            expected = {Path(f).name: (root / f).read_bytes() for f in ["score.h", *files]}
            if extracted != expected:
                raise RuntimeError(f"{target}: unexpected or altered extracted files")

        for flag in ["--windows", "--linux", "--macos"] + (["--import-lib"] if dynamic else []):
            index = args.index(flag)
            command(*args[:index], *args[index + 2:], "--out", package, reject=True)
        bad = args.copy()
        bad[args.index("--macos") + 1] = payloads["linux-x64"][0]
        command(*bad, "--out", package, reject=True)
        wrong_kind = args.copy()
        wrong_kind[args.index("--windows") + 1] = (
            "windows/static/score.lib" if dynamic else "windows/dynamic/score.lib")
        command(*wrong_kind, "--out", package, reject=True)
        (root / "missing.h").write_text(HEADER.replace("score(", "wrong("), encoding="utf-8")
        wrong_symbol = args.copy()
        wrong_symbol[args.index("--header") + 1] = "missing.h"
        command(*wrong_symbol, "--out", package, reject=True)
        if package.read_bytes() != data:
            raise RuntimeError("A failed repack modified the previous package")
        damaged = root / f"{kind}-corrupt.huelib"
        damaged.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
        command("inspect", damaged, reject=True)
        print(f"{kind}: identical repacks, three extractions and rejection paths passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new fixture directory")
    parser.add_argument("--mingw-cc", default="gcc")
    parser.add_argument("--llvm-bin", type=Path, help="defaults to rustc's LLVM tools")
    parser.add_argument("--distro", help="WSL distribution name")
    parser.add_argument("--wsl-bin", help="Linux directory containing native cc and clang")
    parser.add_argument("--hue", type=Path, help="also test pack/inspect/extract with this CLI")
    options = parser.parse_args()
    build(options.output.resolve(), options)
    if options.hue:
        check_packages(options.output.resolve(), options.hue.resolve())


if __name__ == "__main__":
    main()
