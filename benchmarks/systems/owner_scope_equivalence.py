"""Compare release-machine-code bytes of the direct and inline owner-scope exports.
Run the example with --link-map, for both Windows C and Cranelift backends.
Usage: python owner_scope_equivalence.py DIRECTORY
DIRECTORY contains c-release.exe, cranelift-release.exe, c.map, cranelift.map.
"""
from pathlib import Path
import re
import struct
import sys


def compare(directory: Path, backend: str) -> None:
    image = (directory / f"{backend}-release.exe").read_bytes()
    pe = struct.unpack_from("<I", image, 0x3C)[0]
    assert image[pe:pe + 4] == b"PE\0\0", "expected a Windows PE executable"
    count = struct.unpack_from("<H", image, pe + 6)[0]
    optional_size = struct.unpack_from("<H", image, pe + 20)[0]
    sections = []
    for i in range(count):
        offset = pe + 24 + optional_size + 40 * i
        _, virtual_size, address, raw_size, raw = struct.unpack_from("<8sIIII", image, offset)
        sections.append((address, max(virtual_size, raw_size), raw))

    def file_offset(rva: int) -> int:
        for address, size, raw in sections:
            if address <= rva < address + size:
                return raw + rva - address
        raise ValueError(f"RVA {rva:x} is outside native sections")

    link_map = (directory / f"{backend}.map").read_text()
    addrs = {}
    for address, symbol in re.findall(r"^([0-9a-fA-F]+)\s+[0-9a-fA-F]+\s+\d+\s+(direct|scoped|main)\s*$", link_map, re.M):
        addrs.setdefault(symbol, int(address, 16))
    direct, scoped, end = (file_offset(addrs[name]) for name in ("direct", "scoped", "main"))
    assert direct < scoped < end, "expected matched neighboring exported functions"
    a, b = image[direct:scoped], image[scoped:end]
    assert a == b, f"{backend}: emitted code is different"
    print(f"{backend}: {len(a)} identical code-and-alignment bytes per export")


if __name__ == "__main__":
    for compiler_backend in ("c", "cranelift"):
        compare(Path(sys.argv[1]), compiler_backend)
