"""Deterministic native UTF-8 HashSet differential gate.
Usage: python hash_set_oracle.py PATH_TO_HUE OUTPUT_DIRECTORY
"""
from pathlib import Path
import random
import subprocess
import sys


def literal(value: str) -> str:
    return '"' + value.replace('\\', '\\\\').replace('"', '\\"').replace('\0', '\\0') + '"'


def generate() -> str:
    rng = random.Random(0x5E7)
    keys = ["", "a", "i", "alpha", "Alpha", "a\0b", "a\0c", "é", "δ", "long key " + "x" * 32, "another key " + "y" * 29]
    chunks = ["use std::collections::HashSet; use std::alloc::Refuse;"]
    for case in range(32):
        known = set()
        body = [f"@fn case_{case}()->i32 {{", "let mut s=HashSet::new();"]
        for step in range(20):
            key = rng.choice(keys)
            operation = rng.randrange(4)
            # A new empty key can fit in a spare table bucket with no allocation.
            # Use nonempty new keys for allocator-refusal oracle cases.
            if operation == 3 and key == "" and key not in known:
                key = "alpha"
            failure = case * 100 + step + 1
            k = literal(key)
            if operation == 0:
                known.add(key)
                body.append(f"if !s.try_insert@({k}){{return {failure};}}")
            elif operation == 1:
                expect = str(key in known).lower()
                known.discard(key)
                body.append(f"if s.remove({k})!={expect}{{return {failure};}}")
            elif operation == 2:
                expect = str(key in known).lower()
                body.append(f"if s.contains({k})!={expect}{{return {failure};}}")
            else:
                expect = str(key in known).lower()
                body.append(f"let refused={{#[allocator(Refuse)] s.try_insert@({k})}}; if refused!={expect}{{return {failure};}}")
            body.append(f"if s.len()!={len(known)}{{return {failure};}}")
        for i, key in enumerate(keys):
            body.append(f"if s.contains({literal(key)})!={str(key in known).lower()}{{return {case*100+50+i};}}")
        body.append("0}")
        chunks.extend(body)
    chunks.append("@fn main()->i32 {")
    for case in range(32):
        chunks.append(f"let r=case_{case}@();if r!=0{{return r;}}")
    chunks.append("0}")
    return "\n".join(chunks) + "\n"


if __name__ == "__main__":
    hue = Path(sys.argv[1]).resolve()
    output = Path(sys.argv[2]).resolve()
    output.mkdir(parents=True, exist_ok=True)
    source = output / "oracle.hue"
    source.write_text(generate(), encoding="utf-8")
    subprocess.run([str(hue), "verify", str(source), "--deny-trust", "--deny-unchecked"], check=True, stdout=subprocess.DEVNULL)
    for backend in ("c", "cranelift"):
        for release in (False, True):
            executable = output / f"{backend}-{'release' if release else 'dev'}.exe"
            cmd = [str(hue), "build", str(source), "--backend", backend, "--out", str(executable), "--deny-trusted-c"]
            if release:
                cmd.append("--release")
            subprocess.run(cmd, check=True)
            subprocess.run([str(executable)], check=True)
            print(f"PASS {backend} release={release}: 640 operations", flush=True)
