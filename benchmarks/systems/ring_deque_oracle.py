"""Deterministic native deque differential gate (requires Hue CLI + std).
Usage: python ring_deque_oracle.py PATH_TO_HUE OUTPUT_DIRECTORY
"""
from collections import deque
from pathlib import Path
import random
import subprocess
import sys


def generate() -> str:
    rng = random.Random(0xD3C0)
    chunks = ["use std::collections::ring::{empty,try_push_front,try_push_back,pop_front,pop_back,get};"]
    cases = 64
    for case in range(cases):
        cap = [0, 1, 2, 3, 5, 8, 17, 32][case % 8]
        kind = "i32" if case < cases // 2 else "u16"
        q = deque()
        body = [f"fn case_{case}()->i32 {{", f"let mut slots:[Option<{kind}>;{cap}]=[{','.join(['None'] * cap)}];", f"let mut c=empty({cap});"]
        for step in range(12):
            operation = rng.randrange(5)
            value = rng.randrange(1, 1000)
            failure = case * 100 + step + 1
            if operation < 2:
                side = "front" if operation == 0 else "back"
                body.append(f"let r=try_push_{side}(&mut slots,c,{value});")
                if len(q) == cap:
                    body.append(f"if r!=None{{return {failure};}}")
                else:
                    (q.appendleft if operation == 0 else q.append)(value)
                    body.append(f"if r==None{{return {failure};}} c=r.inner();")
            elif operation < 4:
                side = "front" if operation == 2 else "back"
                expected = (q.popleft if operation == 2 else q.pop)() if q else 0
                body.append(f"let r=pop_{side}(&mut slots,c); if (r.value??0)!={expected}{{return {failure};}} c=r.cursor;")
            else:
                offset = rng.randrange(len(q) + 2)
                expected = q[offset] if offset < len(q) else 0
                body.append(f"if (get(&slots,c,{offset})??0)!={expected}{{return {failure};}}")
            body.append(f"if c.len()!={len(q)}{{return {failure};}}")
        for offset, expected in enumerate(q):
            body.append(f"if (get(&slots,c,{offset})??0)!={expected}{{return {case*100+50+offset};}}")
        body.append("0}")
        chunks.extend(body)
    chunks.append("fn main()->i32 {")
    for case in range(cases):
        chunks.append(f"let r=case_{case}();if r!=0{{return r;}}")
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
            command = [str(hue), "build", str(source), "--backend", backend, "--out", str(executable), "--deny-trusted-c"]
            if release:
                command.append("--release")
            subprocess.run(command, check=True)
            subprocess.run([str(executable)], check=True)
            print(f"PASS {backend} release={release}: 768 operations", flush=True)
