# Execute only the controlled environment fixture. No parent variable is changed.
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve(strict=True)
env = os.environ.copy()
env["HUE_TEST_ENVIRONMENT_VALUE_20261229"] = "A" + chr(0x2603) + " Z"
env["HUE_TEST_ENVIRONMENT_EMPTY_20261229"] = ""
env.pop("HUE_TEST_ENVIRONMENT_MISSING_20261229", None)
with tempfile.TemporaryDirectory(prefix="hue-env-") as temp:
    cwd = Path(temp) / ("cwd-" + chr(0x2603))
    cwd.mkdir()
    subprocess.run([str(exe)], cwd=cwd, env=env, check=True)
