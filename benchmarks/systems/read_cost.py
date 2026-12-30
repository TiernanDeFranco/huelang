"""Compare one identical array read on Windows x64. Pass a checkout-built hue.exe."""
from hashlib import sha256
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


CASES = {
    "proof": ("req: [i < 4]", "let x = (*data)[i]; x", "VERIFIED"),
    "trust": ("", '#trust[i < 4, reason = "probe"]; let x = (*data)[i]; x', "CONDITIONAL"),
    "unchecked": (
        "",
        '#unchecked[bounds, reason = "probe"] let x = (*data)[i]; x',
        "UNVERIFIED",
    ),
    "check": ("", "#check[i < 4]; let x = (*data)[i]; x", "VERIFIED"),
}


def pe_text(path):
    data = path.read_bytes()
    off = struct.unpack_from("<I", data, 60)[0]
    if data[off : off + 4] != b"PE\0\0":
        raise ValueError("Expected a PE image")
    count = struct.unpack_from("<H", data, off + 6)[0]
    table = off + 24 + struct.unpack_from("<H", data, off + 20)[0]
    for i in range(count):
        name, size, _, raw, pos = struct.unpack_from("<8sIIII", data, table + 40 * i)
        if name.rstrip(b"\0") == b".text" and 0 < size <= raw and pos + size <= len(data):
            return data[pos : pos + size]
    raise ValueError("Missing or malformed .text section")


def measure(cli, root, profile):
    flags = ["--release"] if profile == "release" else []
    results = {}
    reference = {}
    for name, (contract, body, expected) in CASES.items():
        folder = root / name
        folder.mkdir(exist_ok=True)
        src = folder / "main.hue"
        src.write_text(
            f"""fn read(data: &[i32; 4], i: usize) -> i32 {contract} {{
    {body}
}}
fn main() -> i32 {{
    let a: [i32; 4] = [1,2,3,0];
    read(&a, 3)
}}
""",
            encoding="utf-8",
        )
        run = subprocess.check_output
        report = json.loads(run([cli, "verify", src, "--audit", "--clean", "--json"]))
        if report["status"] != expected or report["audit"]["status"] != expected:
            raise ValueError(f"unexpected verification status for {name}")
        ir = run([cli, "ir", src, "--cranelift", *flags])
        row = results[name] = {
            "status": expected,
            "source_sha256": sha256(src.read_bytes()).hexdigest(),
            "ir_sha256": sha256(ir).hexdigest(),
            "ir_matches_proof": ir == reference.setdefault("ir", ir),
            "branches": ir.count(b"brif "),
            "traps": ir.count(b"trap"),
        }
        for backend in ["c", "cranelift"]:
            exe = folder / f"{backend}-{profile}.exe"
            build = json.loads(run([
                cli, "build", src, "--backend", backend, "--clean", "--json", "--out", exe, *flags
            ]))
            subprocess.run([exe], check=True, cwd=folder, timeout=10)
            code = pe_text(exe)
            row[backend] = {
                "exit": 0,
                "object_bytes": build["native"]["object_bytes"],
                "text_bytes": len(code),
                "text_sha256": sha256(code).hexdigest(),
                "text_matches_proof": code == reference.setdefault(backend, code),
            }
    return results


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="hue-read-cost-") as path:
        report = {mode: measure(compiler, Path(path), mode) for mode in ["dev", "release"]}
    print(json.dumps({"compiler_sha256": sha256(compiler.read_bytes()).hexdigest(), **report}, indent=2))
    for mode, rows in report.items():
        for label in ("proof", "trust", "unchecked"):
            row = rows[label]
            if (row["branches"] or row["traps"] or not row["ir_matches_proof"] or
                    not all(row[b]["text_matches_proof"] for b in ("c", "cranelift"))):
                raise SystemExit(f"Inspect changed read code for {mode}/{label}")
        if not rows["check"]["branches"] or not rows["check"]["traps"]:
            raise SystemExit(f"Missing explicit read guard in {mode}")
