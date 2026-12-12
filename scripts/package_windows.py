"""Build a relocatable, offline Windows x64 Hue distribution."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tempfile
import urllib.request
from zipfile import ZIP_DEFLATED, ZipFile


ROOT = Path(__file__).resolve().parents[1]
TAG = "20261202"
ARCHIVE = f"llvm-mingw-{TAG}-ucrt-x86_64.zip"
URL = f"https://github.com/mstorsjo/llvm-mingw/releases/download/{TAG}/{ARCHIVE}"
SHA256 = "89853ceeae5863c9e69b13576d0da910b586aff5b250a3a4c2951cd71b497158"
TOOLCHAIN = "libexec/llvm-mingw"
TOOLS = {
    "bin/clang.exe", "bin/clang-23.exe", "bin/ld.lld.exe", "bin/llvm-ar.exe", "bin/libLLVM-23.dll",
    "bin/libclang-cpp.dll", "bin/libc++.dll", "bin/libunwind.dll",
    "bin/mingw32-common.cfg", "bin/x86_64-w64-windows-gnu.cfg",
    "bin/x86_64-pc-windows-gnu.cfg", "LICENSE.TXT",
    "lib/clang/23/lib/windows/libclang_rt.builtins-x86_64.a",
}


def verify_archive(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != SHA256:
        raise ValueError(f"SHA-256 mismatch for {path}; expected {SHA256}")


def get_archive(path, offline):
    if not path.is_file():
        if offline:
            raise ValueError(f"Supply the pinned vendor archive at {path} for an offline package build")
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="download-", dir=path.parent) as scratch:
            staged = Path(scratch) / ARCHIVE
            request = urllib.request.Request(URL, headers={"User-Agent": "Hue distribution builder"})
            print(f"Fetching {URL}", flush=True)
            with urllib.request.urlopen(request, timeout=90) as response, staged.open("wb") as output:
                shutil.copyfileobj(response, output, 1024 * 1024)
            verify_archive(staged)
            staged.replace(path)
    else:
        verify_archive(path)


def build_cli(offline):
    target_dir = ROOT / "target" / "portable-build"
    target = "x86_64-pc-windows-msvc"
    env = dict(os.environ)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    env["RUSTFLAGS"] = "-C target-feature=+crt-static"
    command = ["cargo", "build", "--release", "--locked", "--target", target,
               "--target-dir", str(target_dir), "--bin", "hue"]
    if offline:
        command.append("--offline")
    subprocess.run(command, cwd=ROOT, env=env, check=True)
    return target_dir / target / "release" / "hue.exe"


def included(name):
    return (name in TOOLS
            or name.startswith("include/") and not name.startswith("include/c++/")
            or name.startswith(("lib/clang/23/include/", "x86_64-w64-mingw32/lib/",
                                "x86_64-w64-mingw32/share/mingw32/", "share/licenses/")))


def write_package(destination, executable, vendor):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="publish-", dir=destination.parent) as scratch:
        staged = Path(scratch) / destination.name
        with ZipFile(vendor) as upstream, ZipFile(staged, "w", ZIP_DEFLATED, compresslevel=6) as bundle:
            found = set()
            for item in upstream.infolist():
                if item.is_dir():
                    continue
                parts = PurePosixPath(item.filename).parts
                root, *relative = parts
                if root != ARCHIVE.removesuffix(".zip") or ".." in parts or "\\" in item.filename:
                    raise ValueError(f"Unexpected member in vendor archive: {item.filename}")
                name = "/".join(relative)
                if included(name):
                    with upstream.open(item) as source, bundle.open(f"{TOOLCHAIN}/{name}", "w") as out:
                        shutil.copyfileobj(source, out, 1024 * 1024)
                    found.add(name)
            if missing := TOOLS - found:
                raise ValueError(f"Bundled tool files missing: {', '.join(sorted(missing))}")
            bundle.write(executable, "hue.exe")
            for source in sorted((ROOT / "std" / "src").rglob("*")):
                if source.is_file() and (
                    source.suffix in {".hue", ".c", ".h", ".inc", ".S", ".md"}
                    or source.name in {"COPYING", "LICENSE", "LICENSE.txt", "README"}
                ):
                    bundle.write(source, source.relative_to(ROOT).as_posix())
            bundle.write(ROOT / "examples" / "native" / "main.hue", "examples/hello/main.hue")
            for name in ("file_io", "binary_io", "compression", "packed_animation", "ffi_round_trip", "ffi_windows"):
                for source in sorted((ROOT / "examples" / name).rglob("*")):
                    if source.is_file() and source.suffix in {".hue", ".md", ".c", ".h"}:
                        bundle.write(source, source.relative_to(ROOT).as_posix())
            bundle.writestr("README.txt", """Hue for Windows x64

Extract the whole archive. Open PowerShell in the extracted directory.

    .\\hue.exe build examples/hello --out hello.exe
    .\\hello.exe

Use hue.exe from any directory by its full path, or put this folder on PATH.
Keep std and libexec beside hue.exe. This package works offline.
Hue selects the bundled linker. To choose another compatible LLD build,
pass --linker PATH to hue build.
The native toolchain's notices are in libexec/llvm-mingw/LICENSE.TXT.
""")
            bundle.writestr("hue-portable.json", json.dumps({
                "format": 1, "host": "windows-x64", "native_tools": {"source": URL, "sha256": SHA256},
            }, indent=2) + "\n")
        staged.replace(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, default=ROOT / "target" / "portable-input" / ARCHIVE)
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "dist" / "hue-windows-x64.zip")
    parser.add_argument("--offline", action="store_true", help="use local vendor and Cargo inputs")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Build this Windows release on a Windows host")
    get_archive(args.archive.resolve(), args.offline)
    write_package(args.out.resolve(), build_cli(args.offline), args.archive.resolve())
    print(f"{args.out.resolve()} ({args.out.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
