"""Build the per-user installer from the Hue Windows x64 ZIP."""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "target" / "dist"
SCRIPT = Path(__file__).with_name("windows_installer.iss")
REQUIRED = {"hue.exe", "hue-portable.json", "std/src/lib.hue", "examples/hello/main.hue",
            "libexec/llvm-mingw/bin/clang.exe", "libexec/llvm-mingw/bin/ld.lld.exe"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iscc", type=Path, help="path to the Inno Setup command-line compiler")
    parser.add_argument("--zip", type=Path, default=DIST / "hue-windows-x64.zip")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--test-key", help=r"isolated HKCU test key under Software\HueInstallerTest")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Build this installer on Windows")
    iscc = args.iscc or shutil.which("ISCC.exe")
    if iscc is None:
        parser.error("Supply --iscc PATH to Inno Setup's ISCC.exe")
    compiler = Path(iscc).resolve(strict=True)
    options = []
    if args.test_key is not None:
        match = re.fullmatch(r"Software\\HueInstallerTest\\([A-Za-z0-9_-]{1,40})", args.test_key)
        if match is None:
            parser.error(r"Use --test-key Software\HueInstallerTest\<id> with an ID of at most 40 characters")
        options = [f"/DTestKey={args.test_key}", f"/DTestId={match[1]}"]
    name = "hue-windows-x64-setup" if not options else "hue-windows-x64-setup-test"
    output = (args.out or DIST / f"{name}.exe").resolve()
    if options and output == DIST / "hue-windows-x64-setup.exe":
        parser.error("A test build must not replace the production installer")
    version, = re.findall(r'^version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hue-setup-", dir=output.parent) as scratch:
        directory = Path(scratch)
        payload = directory / "payload"
        with ZipFile(args.zip) as archive:
            if missing := REQUIRED.difference(archive.namelist()):
                raise ValueError(f"Incomplete Hue package: {', '.join(sorted(missing))}")
            archive.extractall(payload)
        subprocess.run([str(compiler), "/Q", f"/O{directory}", f"/F{name}",
                        f"/DPayloadDir={payload}", f"/DHueVersion={version}", *options,
                        str(SCRIPT)], check=True)
        (directory / f"{name}.exe").replace(output)
    print(f"{output} ({output.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
