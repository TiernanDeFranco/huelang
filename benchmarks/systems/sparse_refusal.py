"""Compare public removal proofs with a bounds-only caller on Windows x64."""
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from read_cost import pe_text


ROOT = Path(__file__).resolve().parents[2]


def compare(cli, project):
    for module in ("model.hue", "ops.hue"):
        shutil.copyfile(ROOT / "examples/sparse_store" / module, project / module)
    source = (ROOT / "tests/fixtures/std_stress_sparse_refusal.hue").read_text(encoding="utf-8")
    # Keep the local length and index proofs needed to read the returned cell.
    control = "\n".join(line for line in source.splitlines()
                        if "#assert[" not in line or ".len ==" in line or "watch <" in line)
    if source.count("#assert[") - control.count("#assert[") != 5:
        raise ValueError("Review the control after assertion edits")
    entry = project / "main.hue"
    result = {}
    reference = {}
    for label, text in (("observer", source), ("bounds", control)):
        entry.write_text(text, encoding="utf-8")
        report = json.loads(subprocess.check_output([
            cli, "verify", entry, "--audit", "--deny-trust", "--deny-unchecked", "--clean", "--json",
        ]))
        if report["status"] != "VERIFIED" or report["diagnostics"]:
            raise ValueError(report["diagnostics"])
        row = result[label] = {"obligations": report["audit"]["summary"]["proven_obligations"]}
        for backend in ("c", "cranelift"):
            exe = project / f"{backend}.exe"
            subprocess.check_output([
                cli, "build", entry, "--clean", "--release", "--backend", backend, "--out", exe,
            ])
            subprocess.run([exe], cwd=project, check=True, timeout=10)
            code = pe_text(exe)
            if code != reference.setdefault(backend, code):
                raise ValueError(f"Different {backend} code with observer assertions")
            row[backend] = dict(exit=0, image_bytes=exe.stat().st_size,
                                text_bytes=len(code), text_sha256=sha256(code).hexdigest())
    return result


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="hue-refusal-") as path:
        print(json.dumps(compare(compiler, Path(path)), indent=2))
