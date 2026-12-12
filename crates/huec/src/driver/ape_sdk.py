"""Private Linux/WSL SDK helper, embedded by the Hue CLI. Probe is read-only."""

import hashlib
import os
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

URL = "https://cosmo.zip/pub/cosmocc/cosmocc-4.0.2.zip"
SHA = "85b8c37a406d862e656ad4ec14be9f6ce474c1b436b9615e91a55208aced3f44"
WRAPPER = "76f90c8d0de4d1197a581aaae659998e532720e6c034f5264b9719cc18f8b617"
DRIVER = "bin/x86_64-unknown-cosmo-cc"
MARKER = ".hue-archive-sha256"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise ValueError("unexpected SDK download redirect")


def archive(dest, fixture):
    if fixture and not Path(fixture).is_absolute():
        raise ValueError("local SDK archive must be an absolute Linux path")
    source = (open(fixture, "rb") if fixture else
              urllib.request.build_opener(NoRedirect).open(URL, timeout=60))
    digest = hashlib.sha256()
    with source, dest.open("xb") as output:
        while True:
            chunk = source.read(1024 * 1024)
            if not chunk:
                break
            if output.tell() + len(chunk) > 441763966:
                raise ValueError("unexpected SDK archive size")
            digest.update(chunk)
            output.write(chunk)
    if digest.hexdigest() != SHA:
        raise ValueError("Cosmopolitan 4.0.2 archive SHA-256 mismatch")


def unpack(path, root):
    # Write all regular files first, never following a link from the archive.
    links = []
    with zipfile.ZipFile(path) as z:
        for item in z.infolist():
            name = Path(item.filename)
            if name.is_absolute() or ".." in name.parts or not name.parts:
                raise ValueError("unsafe SDK member")
            mode = item.external_attr >> 16
            out = root / name
            out.parent.mkdir(parents=True, exist_ok=True)
            if stat.S_ISDIR(mode):
                out.mkdir(exist_ok=True)
            elif stat.S_ISLNK(mode):
                target = Path(z.read(item).decode())
                if target.is_absolute() or not (out.parent / target).resolve().is_relative_to(root):
                    raise ValueError("unsafe SDK link")
                links.append((out, target))
            elif stat.S_ISREG(mode):
                with z.open(item) as src, out.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                out.chmod(mode & 0o700)
            else:
                raise ValueError("unsupported SDK member type")
    for out, target in links:
        out.symlink_to(target)
    for out, _ in links:
        if not out.resolve(strict=True).is_relative_to(root):
            raise ValueError("SDK link chain leaves the installation")


def prepare(root):
    # Only convert the SDK's executable tools, never libraries or app outputs.
    loader, tool = root / "bin/ape-x86_64.elf", root / "bin/assimilate"
    work = []
    for folder in ("bin", "libexec"):
        for path in (root / folder).rglob("*"):
            if not path.is_symlink() and path.is_file() and os.access(path, os.X_OK):
                with path.open("rb") as stream:
                    if stream.read(8) == b"MZqFpD='":
                        work.append(path)
    # The conversion utility is itself APE, so convert it last.
    for path in sorted(work, key=lambda p: p == tool):
        tmp = path.with_name(".hue-elf-" + path.name)
        subprocess.run([loader, tool, "-x", "-e", "-o", tmp, path], check=True,
                       cwd=root, timeout=30, stdout=subprocess.DEVNULL)
        with tmp.open("rb") as stream:
            if stream.read(4) != b"\x7fELF":
                raise ValueError("SDK tool conversion failed")
        tmp.chmod(path.stat().st_mode & 0o700)
        tmp.replace(path)


def installed(root):
    if not os.path.lexists(root):
        return False
    driver = root / DRIVER
    if (root.is_symlink() or root.stat().st_uid != os.getuid()
            or root.stat().st_mode & 0o022
            or (root / MARKER).read_text() != SHA
            or driver.resolve(strict=True) != root / "bin/cosmocross"
            or not os.access(driver, os.X_OK)
            or hashlib.sha256(driver.read_bytes()).hexdigest() != WRAPPER):
        raise ValueError("invalid SDK cache: " + str(root))
    for name in ("bin/x86_64-linux-cosmo-gcc", "bin/fixupobj", "bin/zipcopy"):
        tool = root / name
        with tool.open("rb") as f:
            if not os.access(tool, os.X_OK) or f.read(4) != b"\x7fELF":
                raise ValueError("invalid SDK helper: " + name)
    return True


def main(action, cache, fixture):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise ValueError("the APE SDK requires x86-64 Linux or WSL")
    if action not in ("probe", "install"):
        raise ValueError("expected probe or install")
    base = Path(cache or os.getenv("XDG_CACHE_HOME") or Path.home() / ".cache")
    if not base.is_absolute():
        raise ValueError("expected an absolute Linux cache path")
    parent = base.resolve() / "hue/cosmocc"
    if any(c.isspace() for c in str(parent)):
        raise ValueError("Cosmopolitan requires a cache path without spaces")
    dest = parent / "4.0.2-x86_64"
    if not installed(dest):
        if action == "probe":
            return 3
        os.umask(0o077)
        parent.mkdir(parents=True, exist_ok=True)
        if parent.resolve() != parent or parent.stat().st_uid != os.getuid() or parent.stat().st_mode & 0o022:
            raise ValueError("expected a private SDK cache directory")
        with tempfile.TemporaryDirectory(prefix=".install-", dir=parent) as stage:
            path = Path(stage) / "sdk.zip"
            archive(path, fixture)
            root = Path(stage) / "sdk"
            root.mkdir()
            unpack(path, root)
            prepare(root)
            (root / MARKER).write_text(SHA)
            installed(root)
            try:
                root.rename(dest)
            except OSError:
                # Another installer may have atomically published first.
                if not installed(dest):
                    raise
    print(dest / DRIVER)
    return 0


try:
    sys.exit(main(*sys.argv[1:]))
except Exception as exc:
    print("Hue APE SDK:", str(exc)[:350], file=sys.stderr)
    sys.exit(1)
