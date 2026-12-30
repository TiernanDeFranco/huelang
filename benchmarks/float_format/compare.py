from pathlib import Path
import subprocess as sp, tempfile, argparse, statistics, csv
root=Path(__file__).resolve().parents[2]
parser=argparse.ArgumentParser(description="Matched exact-output float formatter microbenchmark")
parser.add_argument("--clang",type=Path,default=root/"target/debug/libexec/llvm-mingw/bin/clang.exe")
parser.add_argument("--baseline",default="ca53e71")
args=parser.parse_args()
with tempfile.TemporaryDirectory(prefix="hue-fmt-bench-") as name:
    d=Path(name);base=d/"baseline.c"
    base.write_bytes(sp.check_output(["git","show",f"{args.baseline}:std/src/fmt/float.c"],cwd=root))
    cc=[str(args.clang),"--target=x86_64-w64-windows-gnu","-O2"]
    sp.run(cc+["-Dhue_fmt_float64=base_fmt_float64","-Dhue_fmt_float32=base_fmt_float32","-c",str(base),"-o",str(d/"baseline.o")],check=True)
    sp.run(cc+[str(root/"std/src/fmt/float.c"),str(root/"benchmarks/float_format/compare.c"),str(d/"baseline.o"),"-o",str(d/"compare.exe")],check=True)
    output=sp.check_output([str(d/"compare.exe")],text=True)
    print(output,end="")
    rows=[list(map(float,row)) for row in csv.reader(output.splitlines()[1:])]
    med=[statistics.median(row[i] for row in rows) for i in range(1,5)]
    print(f"f64 {med[0]:.3f} -> {med[1]:.3f} ns ({med[0]/med[1]:.2f}x)")
    print(f"f32 {med[2]:.3f} -> {med[3]:.3f} ns ({med[2]/med[3]:.2f}x)")
