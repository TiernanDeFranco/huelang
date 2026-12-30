#!/usr/bin/env python3
"""Build deterministic Hue render modules.

The image command decodes through Pillow, builds a complete mip pyramid, and
can emit RGBA8, BC1 or BC3 blocks. Payloads are packed largest to smallest,
with no padding except the 4x4 block boundaries required by BC formats. The
GLB command extracts and remaps the first primitive. The pack command
deduplicates identical byte payloads by SHA-256.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
import math
from pathlib import Path

try:
    from PIL import Image
except ImportError:  # image command reports a useful error below
    Image = None


def ident(value: str) -> str:
    value = re.sub(r"[^A-Za-z0-9_]", "_", value)
    if not value or value[0].isdigit():
        value = "asset_" + value
    return value.upper()


def bytes_literal(data: bytes) -> str:
    rows = []
    for start in range(0, len(data), 16):
        rows.append("    " + ", ".join(str(value) for value in data[start:start + 16]) + ",")
    return "\n".join(rows)


def number_literal(values: list[float | int]) -> str:
    rows = []
    for start in range(0, len(values), 12):
        literals = []
        for value in values[start:start + 12]:
            literal = f"{float(value):.9g}"
            if "." not in literal and "e" not in literal and "E" not in literal:
                literal += ".0"
            literals.append(literal)
        rows.append("    " + ", ".join(literals) + ",")
    return "\n".join(rows)


def png_size(data: bytes) -> tuple[int, int] | None:
    if data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        return None
    return struct.unpack(">II", data[16:24])


def jpeg_size(data: bytes) -> tuple[int, int] | None:
    if data[:2] != b"\xff\xd8":
        return None
    cursor = 2
    while cursor + 9 <= len(data):
        while cursor < len(data) and data[cursor] != 0xFF:
            cursor += 1
        while cursor < len(data) and data[cursor] == 0xFF:
            cursor += 1
        if cursor >= len(data):
            break
        marker = data[cursor]
        cursor += 1
        if marker in (0xD8, 0xD9):
            continue
        if cursor + 2 > len(data):
            break
        length = struct.unpack_from(">H", data, cursor)[0]
        if length < 2 or cursor + length > len(data):
            break
        if marker in set(range(0xC0, 0xC4)) | set(range(0xC5, 0xC8)) | set(range(0xC9, 0xCC)) | set(range(0xCD, 0xD0)):
            if length < 7:
                break
            height, width = struct.unpack_from(">HH", data, cursor + 3)
            return width, height
        cursor += length
    return None


def webp_size(data: bytes) -> tuple[int, int] | None:
    if data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        return None
    cursor = 12
    while cursor + 8 <= len(data):
        kind = data[cursor:cursor + 4]
        length = struct.unpack_from("<I", data, cursor + 4)[0]
        payload = data[cursor + 8:cursor + 8 + length]
        if kind == b"VP8X" and len(payload) >= 10:
            width = 1 + payload[4] + (payload[5] << 8) + (payload[6] << 16)
            height = 1 + payload[7] + (payload[8] << 8) + (payload[9] << 16)
            return width, height
        cursor += 8 + length + (length & 1)
    return None


def image_info(data: bytes) -> tuple[int, int, str]:
    for parser, name in ((png_size, "png"), (jpeg_size, "jpeg"), (webp_size, "webp")):
        size = parser(data)
        if size is not None:
            return size[0], size[1], name
    raise ValueError("unsupported image header or missing dimensions")


def _rgb565(red: int, green: int, blue: int) -> int:
    return ((red * 31 + 127) // 255 << 11) | ((green * 63 + 127) // 255 << 5) | ((blue * 31 + 127) // 255)


def _unrgb565(value: int) -> tuple[int, int, int]:
    return (((value >> 11) & 31) * 255 // 31,
            ((value >> 5) & 63) * 255 // 63,
            (value & 31) * 255 // 31)


def _distance(a: tuple[int, int, int, int], b: tuple[int, int, int, int]) -> int:
    return sum((int(x) - int(y)) ** 2 for x, y in zip(a, b))


def _bc1_block(pixels: list[tuple[int, int, int, int]], allow_alpha: bool) -> bytes:
    opaque = [pixel for pixel in pixels if pixel[3] >= 128]
    colors = opaque or [(0, 0, 0, 0)]
    lo = min(colors, key=lambda pixel: (pixel[0] + pixel[1] + pixel[2], pixel))
    hi = max(colors, key=lambda pixel: (pixel[0] + pixel[1] + pixel[2], pixel))
    c0 = _rgb565(*hi[:3])
    c1 = _rgb565(*lo[:3])
    if allow_alpha and len(opaque) != len(pixels):
        if c0 > c1:
            c0, c1 = c1, c0
        if c0 == c1:
            c1 = max(0, c1 - 1)
        p0 = _unrgb565(c0)
        p1 = _unrgb565(c1)
        palette = [(*p0, 255), (*p1, 255),
                   tuple((p0[i] + p1[i]) // 2 for i in range(3)) + (255,),
                   (0, 0, 0, 0)]
    else:
        if c0 < c1:
            c0, c1 = c1, c0
        if c0 == c1:
            c0 = min(0xffff, c0 + 1)
        p0 = _unrgb565(c0)
        p1 = _unrgb565(c1)
        palette = [(*p0, 255), (*p1, 255),
                   tuple((2 * p0[i] + p1[i]) // 3 for i in range(3)) + (255,),
                   tuple((p0[i] + 2 * p1[i]) // 3 for i in range(3)) + (255,)]
    indices = 0
    for index, pixel in enumerate(pixels):
        if allow_alpha and pixel[3] < 128:
            choice = 3
        else:
            choice = min(range(4), key=lambda candidate: _distance(pixel, palette[candidate]))
        indices |= choice << (2 * index)
    return struct.pack("<HHI", c0, c1, indices)


def _bc3_alpha(pixels: list[tuple[int, int, int, int]]) -> bytes:
    values = [pixel[3] for pixel in pixels]
    alpha0 = max(values)
    alpha1 = min(values)
    if alpha0 == alpha1:
        alpha0 = min(255, alpha0 + 1)
    if alpha0 > alpha1:
        palette = [alpha0, alpha1] + [(6 * alpha0 + alpha1) // 7,
                                      (5 * alpha0 + 2 * alpha1) // 7,
                                      (4 * alpha0 + 3 * alpha1) // 7,
                                      (3 * alpha0 + 4 * alpha1) // 7,
                                      (2 * alpha0 + 5 * alpha1) // 7,
                                      (alpha0 + 6 * alpha1) // 7]
    else:
        palette = [alpha0, alpha1] + [(4 * alpha0 + alpha1) // 5,
                                      (3 * alpha0 + 2 * alpha1) // 5,
                                      (2 * alpha0 + 3 * alpha1) // 5,
                                      (alpha0 + 4 * alpha1) // 5, 0, 255]
    indices = 0
    for index, value in enumerate(values):
        choice = min(range(8), key=lambda candidate: abs(value - palette[candidate]))
        indices |= choice << (3 * index)
    return bytes((alpha0, alpha1)) + indices.to_bytes(6, "little")


def _blocks(level: bytes, width: int, height: int, format_name: str) -> bytes:
    pixels = [tuple(level[(y * width + x) * 4:(y * width + x + 1) * 4])
              for y in range(height) for x in range(width)]
    output = bytearray()
    block_size = 8 if format_name == "bc1" else 16
    for by in range(0, height, 4):
        for bx in range(0, width, 4):
            block = []
            for y in range(by, min(by + 4, height)):
                for x in range(bx, min(bx + 4, width)):
                    block.append(pixels[y * width + x])
            while len(block) < 16:
                block.append(block[len(block) % max(1, len(block))])
            if format_name == "bc1":
                output.extend(_bc1_block(block, True))
            else:
                output.extend(_bc3_alpha(block))
                output.extend(_bc1_block(block, False))
    assert len(output) == ((width + 3) // 4) * ((height + 3) // 4) * block_size
    return bytes(output)


def _mips(image: "Image.Image") -> list[tuple[int, int, bytes]]:
    levels = []
    current = image.convert("RGBA")
    while True:
        width, height = current.size
        levels.append((width, height, current.tobytes()))
        if width == 1 and height == 1:
            return levels
        current = current.resize((max(1, width // 2), max(1, height // 2)), Image.Resampling.LANCZOS)


def hue_bytes(name: str, payload: bytes, width: int, height: int, format_name: str,
              offsets: list[int], mip_widths: list[int], mip_heights: list[int]) -> str:
    values = {"rgba8": 0, "bc1": 1, "bc3": 2}
    return f'''//! Generated by tools/render_assets/render_assets.py.\n//! Mips are packed from largest to smallest. Format values are 0=RGBA8, 1=BC1, 2=BC3.\n\npub const WIDTH: u32 = {width};\npub const HEIGHT: u32 = {height};\npub const FORMAT: u32 = {values[format_name]};\npub const SRGB: u32 = 1;\npub const MIP_COUNT: u32 = {len(offsets)};\npub const DATA_SIZE: u32 = {len(payload)};\npub fn bytes() -> [u8; {len(payload)}] {{ [\n{bytes_literal(payload)}\n] }}\npub fn mip_offsets() -> [u32; {len(offsets)}] {{ [{", ".join(str(value) for value in offsets)}] }}\npub fn mip_widths() -> [u32; {len(mip_widths)}] {{ [{", ".join(str(value) for value in mip_widths)}] }}\npub fn mip_heights() -> [u32; {len(mip_heights)}] {{ [{", ".join(str(value) for value in mip_heights)}] }}\n'''


def emit_image(source: Path, output: Path, format_name: str) -> None:
    if Image is None:
        raise RuntimeError("image assets need Pillow. Install it with: python -m pip install Pillow")
    with Image.open(source) as opened:
        image = opened.convert("RGBA")
        width, height = image.size
        levels = _mips(image)
    payloads = [level[2] if format_name == "rgba8" else _blocks(level[2], level[0], level[1], format_name)
                for level in levels]
    offsets = []
    cursor = 0
    for payload in payloads:
        offsets.append(cursor)
        cursor += len(payload)
    payload = b"".join(payloads)
    widths = [level[0] for level in levels]
    heights = [level[1] for level in levels]
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(hue_bytes(source.stem, payload, width, height, format_name, offsets, widths, heights),
                      encoding="utf-8", newline="\n")


COMPONENT = {5121: ("B", 1), 5123: ("H", 2), 5125: ("I", 4), 5126: ("f", 4)}


def glb_mesh(source: Path) -> str:
    data = source.read_bytes()
    if data[:4] != b"glTF" or len(data) < 20:
        raise ValueError("not a GLB file")
    _, version, total = struct.unpack_from("<4sII", data, 0)
    if version != 2 or total > len(data):
        raise ValueError("unsupported GLB version or length")
    cursor = 12
    doc = None
    binary = b""
    while cursor + 8 <= total:
        length, kind = struct.unpack_from("<II", data, cursor)
        payload = data[cursor + 8:cursor + 8 + length]
        if kind == 0x4E4F534A:
            doc = json.loads(payload.rstrip(b" \t\r\n\x00").decode("utf-8"))
        elif kind == 0x004E4942:
            binary = payload
        cursor += 8 + length
    if not doc or not binary:
        raise ValueError("GLB is missing JSON or BIN")
    accessors = doc.get("accessors", [])
    views = doc.get("bufferViews", [])
    meshes = doc.get("meshes", [])
    if not meshes:
        raise ValueError("GLB has no mesh")
    primitive = meshes[0].get("primitives", [])[0]
    if primitive.get("mode", 4) != 4:
        raise ValueError("only triangle GLB primitives are supported")
    position = accessors[primitive["attributes"]["POSITION"]]

    def accessor_values(accessor: dict, vector: bool) -> list[float | int]:
        view = views[accessor["bufferView"]]
        component, width = COMPONENT.get(accessor["componentType"], (None, 0))
        if component is None:
            raise ValueError("unsupported GLB component type")
        count = int(accessor["count"])
        arity = 3 if vector else 1
        if vector and accessor.get("type") != "VEC3":
            raise ValueError("POSITION must be VEC3")
        stride = int(view.get("byteStride", arity * width))
        base = int(view.get("byteOffset", 0)) + int(accessor.get("byteOffset", 0))
        values: list[float | int] = []
        for index in range(count):
            offset = base + index * stride
            for component_index in range(arity):
                values.append(struct.unpack_from("<" + component, binary, offset + component_index * width)[0])
        return values

    positions = [float(value) for value in accessor_values(position, True)]
    if any(not math.isfinite(value) for value in positions):
        raise ValueError("GLB POSITION contains a non-finite float")
    indices: list[int]
    if "indices" in primitive:
        indices = [int(value) for value in accessor_values(accessors[primitive["indices"]], False)]
    else:
        indices = list(range(len(positions) // 3))
    if len(positions) % 3:
        raise ValueError("POSITION accessor is not a multiple of three")
    unique_positions: list[float] = []
    remapped: list[int] = []
    unique: dict[tuple[float, float, float], int] = {}
    for old in indices:
        if old < 0 or old >= len(positions) // 3:
            raise ValueError("GLB index is outside POSITION accessor")
        vertex = tuple(positions[old * 3:old * 3 + 3])
        new = unique.get(vertex)
        if new is None:
            new = len(unique_positions) // 3
            unique[vertex] = new
            unique_positions.extend(vertex)
        remapped.append(new)
    name = ident(source.stem)
    return f'''//! Generated mesh from {source.name}.\n//! Duplicate referenced vertices are remapped at build time.\n\npub const POSITION_COUNT: u32 = {len(unique_positions) // 3};\npub const INDEX_COUNT: u32 = {len(remapped)};\npub fn positions() -> [f32; {len(unique_positions)}] {{ [\n{number_literal(unique_positions)}\n] }}\npub fn indices() -> [u32; {len(remapped)}] {{ [\n{", ".join(str(value) for value in remapped)}\n] }}\n'''


def emit_glb(source: Path, output: Path) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(glb_mesh(source), encoding="utf-8", newline="\n")


def emit_pack(source: Path, output: Path) -> None:
    entries = sorted(path for path in source.rglob("*") if path.is_file())
    blobs: dict[str, tuple[str, bytes]] = {}
    rows = []
    for path in entries:
        data = path.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        if digest not in blobs:
            blobs[digest] = (ident(path.stem) + "_" + digest[:8] + "_BYTES", data)
        rows.append((path.relative_to(source).as_posix(), digest))
    output.parent.mkdir(parents=True, exist_ok=True)
    text = "//! Generated deduplicated asset pack.\n\n"
    for symbol, data in blobs.values():
        text += f"pub fn {symbol}() -> [u8; {len(data)}] {{ [\n{bytes_literal(data)}\n] }}\n"
    text += f"\npub const COUNT: u32 = {len(rows)};\n"
    for index, (name, digest) in enumerate(rows):
        symbol, data = blobs[digest]
        text += f'pub fn item_{index}_bytes() -> [u8; {len(data)}] {{ {symbol}() }}\n'
    output.write_text(text, encoding="utf-8", newline="\n")


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate importable Hue render assets")
    sub = parser.add_subparsers(dest="command", required=True)
    image = sub.add_parser("image", help="embed PNG, JPEG or WebP bytes and dimensions")
    image.add_argument("source", type=Path)
    image.add_argument("output", type=Path)
    image.add_argument("--format", choices=("rgba8", "bc1", "bc3"), default="rgba8")
    glb = sub.add_parser("glb", help="extract the first GLB mesh positions and indices")
    glb.add_argument("source", type=Path)
    glb.add_argument("output", type=Path)
    pack = sub.add_parser("pack", help="deduplicate a directory into one Hue module")
    pack.add_argument("source", type=Path)
    pack.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.command == "image":
        emit_image(args.source, args.output, args.format)
    elif args.command == "glb":
        emit_glb(args.source, args.output)
    else:
        emit_pack(args.source, args.output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
