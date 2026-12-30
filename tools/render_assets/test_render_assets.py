from __future__ import annotations

import tempfile
import json
import struct
from pathlib import Path

from PIL import Image

import render_assets


def check_image(path: Path, output: Path, format_name: str) -> None:
    render_assets.emit_image(path, output, format_name)
    text = output.read_text(encoding="utf-8")
    assert "pub fn bytes()" in text
    assert "pub const WIDTH: u32 = 7;" in text
    assert "pub const HEIGHT: u32 = 5;" in text
    assert "pub const MIP_COUNT: u32 = 3;" in text
    assert "pub fn mip_offsets()" in text
    payload_length = sum(
        (width * height * 4 if format_name == "rgba8" else
         ((width + 3) // 4) * ((height + 3) // 4) * (8 if format_name == "bc1" else 16))
        for width, height in ((7, 5), (3, 2), (1, 1))
    )
    assert f"pub const DATA_SIZE: u32 = {payload_length};" in text


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="hue-render-assets-") as directory:
        root = Path(directory)
        image = Image.new("RGBA", (7, 5))
        image.putdata([(x * 31, y * 41, (x + y) * 17, 255 if x else 0)
                       for y in range(5) for x in range(7)])
        for suffix in ("png", "webp"):
            source = root / f"source.{suffix}"
            image.save(source, format=suffix.upper())
            for format_name in ("rgba8", "bc1", "bc3"):
                check_image(source, root / f"{suffix}-{format_name}.hue", format_name)
        jpeg = root / "source.jpg"
        image.convert("RGB").save(jpeg, format="JPEG", quality=92, subsampling=0)
        check_image(jpeg, root / "jpeg-rgba8.hue", "rgba8")
        positions = struct.pack("<18f", 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0,
                               0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0)
        indices = struct.pack("<6H", 0, 1, 2, 3, 4, 5)
        blob = positions + indices
        document = {
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": len(blob)}],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": len(positions)},
                            {"buffer": 0, "byteOffset": len(positions), "byteLength": len(indices)}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 6, "type": "VEC3"},
                          {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
        }
        json_chunk = json.dumps(document, separators=(",", ":")).encode("utf-8")
        json_chunk += b" " * ((4 - len(json_chunk) % 4) % 4)
        blob += b"\x00" * ((4 - len(blob) % 4) % 4)
        glb = struct.pack("<4sII", b"glTF", 2, 12 + 8 + len(json_chunk) + 8 + len(blob))
        glb += struct.pack("<II", len(json_chunk), 0x4E4F534A) + json_chunk
        glb += struct.pack("<II", len(blob), 0x004E4942) + blob
        glb_path = root / "duplicate.glb"
        glb_path.write_bytes(glb)
        mesh_text = render_assets.glb_mesh(glb_path)
        assert "POSITION_COUNT: u32 = 3" in mesh_text
        assert "INDEX_COUNT: u32 = 6" in mesh_text
        assert "0.0" in mesh_text and "1.0" in mesh_text
    print("render asset image mips and BC tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
