import subprocess, sys, tempfile
from pathlib import Path
exe=Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="hue-fs-paths-") as directory:
    subprocess.run([str(exe)],cwd=directory,check=True)
