"""Compare public sparse update proofs with a bounds-only caller on Windows x64."""
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from read_cost import pe_text


ROOT = Path(__file__).resolve().parents[2]


def survivor_grid(scenario):
    """Replay the selected observer against the existing all-survivors oracle."""
    fixtures = ROOT / "tests/fixtures"
    moving = scenario == "moves"
    case_name = {"moves": "moving", "grid": "stationary", "stale-grid": "stale",
                 "insert-grid": "insert", "occupied-grid": "occupied"}[scenario]
    observer = (fixtures / f"std_stress_sparse_{case_name}.hue").read_text(encoding="utf-8")
    model = (fixtures / "std_stress_sparse_keyed.hue").read_text(encoding="utf-8")
    setup = model[model.index("fn slot("):model.index("    if store.remove(Key")]
    if scenario in ("stale-grid", "insert-grid", "occupied-grid"):
        attempt = """
    let stale = Key { slot: victim_key.slot, generation: victim_key.generation + 1 };
    let retained = observe(&mut store, stale, victim_key);
    if retained == None || retained.inner() != value(layout, victim) { return false; }
    let removed = store.remove(victim_key);
    if removed == None || removed.inner() != value(layout, victim) { return false; }
    check_survivors(&store, layout, count, victim)
"""
        if scenario == "insert-grid":
            attempt = """
    let outside = observe(&mut store, Key { slot: 8, generation: 1 }, 555, victim_key);
    if outside == None || outside.inner() != value(layout, victim) { return false; }
    if store.entities.len != count { return false; }
    for other in 0..4 {
        if other < count && other != victim {
            let occupied = Key { slot: slot(layout, other), generation: 99 };
            let kept = observe(&mut store, occupied, 666, victim_key);
            if kept == None || kept.inner() != value(layout, victim) { return false; }
            if store.entities.len != count { return false; }
        }
    }
    let fresh = Key { slot: 0, generation: 1 };
    let retained = observe(&mut store, fresh, 777, victim_key);
    if retained == None || retained.inner() != value(layout, victim) { return false; }
    let current = store.read(fresh);
    if count < 4 {
        if current == None || current.inner() != 777 || store.entities.len != count + 1 { return false; }
    } else {
        if current != None || store.entities.len != count { return false; }
    }
    for row in 0..4 {
        if row < count {
            let key = Key { slot: slot(layout, row), generation: generation(layout, row) };
            let actual = store.read(key);
            if actual == None || actual.inner() != value(layout, row) { return false; }
            if key.slot >= store.sparse.len || store.sparse.data[key.slot] != row { return false; }
        }
    }
    true
"""
        if scenario == "occupied-grid":
            attempt = """
    let same = observe(&mut store, victim_key, 555, victim_key);
    if same == None || same.inner() != value(layout, victim) { return false; }
    let newer = Key { slot: victim_key.slot, generation: victim_key.generation + 1 };
    let next = observe(&mut store, newer, 666, victim_key);
    if next == None || next.inner() != value(layout, victim) { return false; }
    let older = Key { slot: victim_key.slot, generation: victim_key.generation - 1 };
    let prior = observe(&mut store, older, 777, victim_key);
    if prior == None || prior.inner() != value(layout, victim) { return false; }
    if store.entities.len != count || store.components.len != count { return false; }
    for row in 0..4 {
        if row < count {
            let key = Key { slot: slot(layout, row), generation: generation(layout, row) };
            let actual = store.read(key);
            if actual == None || actual.inner() != value(layout, row) { return false; }
            if key.slot >= store.sparse.len || store.sparse.data[key.slot] != row { return false; }
        }
    }
    true
"""
        return observer[:observer.index("fn main(")] + setup + attempt + """}

fn main() -> i32 {
    let mut trials: usize = 0;
    for layout in 0..4 {
        for count in 1..5 {
            for victim in 0..4 {
                if victim < count {
                    if !run_case(layout, count, victim) { return 52; }
                    if trials >= 40 { return 53; }
                    trials += 1;
                }
            }
        }
    }
    if trials != 40 { return 53; }
    0
}
"""
    helpers, case = setup.split("fn run_case(")
    case = case.replace("req: [", "req: [watch < 4, ", 1)
    setup = helpers + "fn run_case(watch: usize, " + case
    driver = observer[:observer.index("fn main(")] + setup + """
    let keep = Key { slot: slot(layout, watch), generation: generation(layout, watch) };
    let retained = observe(&mut store, victim_key, keep);
    if retained == None || retained.inner() != value(layout, watch) { return false; }
    check_survivors(&store, layout, count, victim)
}

fn main() -> i32 {
    let mut trials: usize = 0;
    for layout in 0..4 {
        for count in 2..5 {
            for victim in 0..4 {
                for watch in 0..4 {
                    if victim < count && watch + 1 WATCH_OP count && watch != victim {
                        if !run_case(watch, layout, count, victim) { return 39; }
                        if trials >= EXPECTED { return 40; }
                        trials += 1;
                    }
                }
            }
        }
    }
    if trials != EXPECTED { return 40; }
    0
}
"""
    return driver.replace("WATCH_OP", "==" if moving else "<").replace(
        "EXPECTED", "24" if moving else "56")


def generation_variants():
    # Use the same local function in both programs to hold module layout fixed.
    module = (ROOT / "std/src/collections/sparse.hue").read_text(encoding="utf-8")
    driver = (ROOT / "tests/fixtures/std_stress_generations.hue").read_text(encoding="utf-8")
    start = module.index("fn next_generation(")
    helper = module[start:module.index("\n}", start) + 2]
    signature, rest = helper.split("\n    ens: [", 1)
    body = rest[rest.index("\n{"):]
    use = "use std::collections::sparse::next_generation;"
    if driver.count(use) != 1 or driver.count("#[assert(") != 2:
        raise ValueError("Review generation benchmark after driver edits")
    source = driver.replace(use, helper)
    control = "\n".join(line for line in source.splitlines() if "#[assert(" not in line)
    return source, control, control.replace(helper, signature + body)


def advance_variants():
    module = (ROOT / "std/src/collections/sparse.hue").read_text(encoding="utf-8")
    driver = (ROOT / "tests/fixtures/std_stress_advance.hue").read_text(encoding="utf-8")
    start = module.index("fn advance_generation(")
    helper = module[start:module.index("\n}", start) + 2]
    signature, rest = helper.split("\n    ens: [", 1)
    body = rest[rest.index("\n{"):]
    use = "use std::collections::sparse::advance_generation;"
    check = "    if issued == None || issued.inner() != next { return 86; }"
    if driver.count(use) != 1 or driver.count(check) != 1:
        raise ValueError("Review the counter benchmark after driver edits")
    # Prove the increase before testing the exact value against the oracle.
    control = driver.replace(use, helper).replace(check, """    if issued == None { return 86; }
    if issued.inner() != next { return 86; }""")
    marker = "    if issued.inner() != next"
    source = control.replace(marker, "    #[assert(issued.inner() > last)];\n" + marker)
    return source, control, control.replace(helper, signature + body)


def compare(cli, project, scenario="refusal"):
    if scenario == "advance":
        return compare_variants(cli, project, *advance_variants())
    if scenario == "generations":
        return compare_variants(cli, project, *generation_variants())
    for module in ("model.hue", "ops.hue"):
        shutil.copyfile(ROOT / "examples/sparse_store" / module, project / module)
    if scenario == "replay":
        shutil.copyfile(ROOT / "examples/sparse_store/issue.hue", project / "issue.hue")
        source = (ROOT / "tests/fixtures/std_stress_sparse_store.hue").read_text(encoding="utf-8")
        erased = {"#[assert(counters[slot] == advanced.inner())];", "#[assert(replay == None)];"}
        lines = source.splitlines(keepends=True)
        control = [line for line in lines if line.strip() not in erased]
        if len(lines) - len(control) != 3:
            raise ValueError("Review replay proof after driver edits")
        return compare_variants(cli, project, source, "".join(control))
    removed = {"refusal": 5, "stationary": 3, "grid": 3, "moving": 3, "moves": 3,
               "stale": 4, "stale-grid": 4, "insert": 3, "insert-grid": 3,
               "occupied": 4, "occupied-grid": 4}[scenario]
    if scenario in ("grid", "moves", "stale-grid", "insert-grid", "occupied-grid"):
        source = survivor_grid(scenario)
    else:
        source = (ROOT / f"tests/fixtures/std_stress_sparse_{scenario}.hue").read_text(encoding="utf-8")
    # Keep the local length and index proofs needed to read the returned cell.
    control = "\n".join(line for line in source.splitlines()
                        if "#[assert(" not in line or ".len ==" in line
                        or "watch <" in line or "victim <" in line)
    if source.count("#[assert(") - control.count("#[assert(") != removed:
        raise ValueError("Review the control after assertion edits")
    return compare_variants(cli, project, source, control)


def compare_variants(cli, project, source, control, bare=None):
    entry = project / "main.hue"
    result = {}
    reference = {}
    cases = [("observer", source), ("bounds", control)]
    if bare is not None:
        # Removing a postcondition can legitimately bring back branches.
        cases.append(("no_postconditions", bare))
    for label, text in cases:
        entry.write_text(text, encoding="utf-8")
        report = json.loads(subprocess.check_output([
            cli, "verify", entry, "--audit", "--deny-trust", "--deny-unchecked", "--clean", "--json",
        ]))
        if report["status"] != "VERIFIED" or report["diagnostics"]:
            raise ValueError(report["diagnostics"])
        row = result[label] = {"obligations": report["audit"]["summary"]["proven_obligations"]}
        if bare is not None:
            ir = subprocess.check_output([cli, "ir", entry, "--clean", "--release", "--cranelift"])
            row["branches"] = ir.count(b"brif ")
            row["traps"] = ir.count(b"trap")
        for backend in ("c", "cranelift"):
            exe = project / f"{backend}.exe"
            subprocess.check_output([
                cli, "build", entry, "--clean", "--release", "--backend", backend, "--out", exe,
            ])
            subprocess.run([exe], cwd=project, check=True, timeout=10)
            code = pe_text(exe)
            if label != "no_postconditions" and code != reference.setdefault(backend, code):
                raise ValueError(f"Different {backend} code with observer assertions")
            row[backend] = dict(exit=0, image_bytes=exe.stat().st_size,
                                text_bytes=len(code), text_sha256=sha256(code).hexdigest())
    return result


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="hue-refusal-") as path:
        scenario = sys.argv[2] if len(sys.argv) > 2 else "refusal"
        print(json.dumps(compare(compiler, Path(path), scenario), indent=2))
