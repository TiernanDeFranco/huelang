"""Exercise Hue setup with a dedicated registry key and process-only PATH."""

import argparse
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import winreg


TEST_PREFIX = r"Software\HueInstallerTest"
SILENT = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]


def file_description(executable):
    version = ctypes.WinDLL("version", use_last_error=True)
    size_of = version.GetFileVersionInfoSizeW
    size_of.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(wintypes.DWORD)]
    size_of.restype = wintypes.DWORD
    read = version.GetFileVersionInfoW
    read.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    read.restype = wintypes.BOOL
    query = version.VerQueryValueW
    query.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_void_p),
                      ctypes.POINTER(wintypes.UINT)]
    query.restype = wintypes.BOOL
    size = size_of(str(executable), None)
    if not size:
        return None
    resource = ctypes.create_string_buffer(size)
    if not read(str(executable), 0, size, resource):
        return None
    pointer, length = ctypes.c_void_p(), wintypes.UINT()
    if not query(resource, r"\VarFileInfo\Translation", ctypes.byref(pointer), ctypes.byref(length)):
        return None
    words = ctypes.cast(pointer, ctypes.POINTER(wintypes.WORD))
    translations = [f"{words[i]:04x}{words[i + 1]:04x}" for i in range(0, length.value // 2, 2)]
    for translation in translations:
        key = rf"\StringFileInfo\{translation}\FileDescription"
        if query(resource, key, ctypes.byref(pointer), ctypes.byref(length)):
            return ctypes.wstring_at(pointer).rstrip()
    return None


def run(arguments, cwd, env=None, log=None):
    result = subprocess.run(arguments, cwd=cwd, env=env, capture_output=True,
                            text=True, encoding="utf-8", errors="replace", timeout=120)
    if result.returncode:
        detail = result.stdout + result.stderr
        if log and log.is_file():
            detail += "\n" + "\n".join(log.read_text(encoding="utf-8-sig", errors="replace").splitlines()[-35:])
        raise RuntimeError(f"{arguments}: exit {result.returncode}\n{detail}")
    return result.stdout


def finish_uninstall(log):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            text = log.read_text(encoding="utf-8-sig", errors="replace")
            if text.rstrip().endswith("Log closed."):
                if "Uninstallation process succeeded." not in text:
                    raise RuntimeError("Uninstall failed\n" + "\n".join(text.splitlines()[-35:]))
                # The launcher can finish while the detached uninstaller still owns the log.
                log.unlink()
                return
        except (FileNotFoundError, PermissionError):
            pass
        time.sleep(0.1)
    raise RuntimeError(f"Uninstaller did not finish writing {log}")


def path_value(key):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as handle:
            return winreg.QueryValueEx(handle, "Path")
    except FileNotFoundError:
        return None


def key_exists(key):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key):
            return True
    except FileNotFoundError:
        return False


def seed_path(key, value):
    with winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER, key, 0, winreg.KEY_SET_VALUE) as handle:
        if value is None:
            try:
                winreg.DeleteValue(handle, "Path")
            except FileNotFoundError:
                pass
        else:
            winreg.SetValueEx(handle, "Path", 0, winreg.REG_EXPAND_SZ, value)


def expect_path(key, value, value_type=None):
    expected = None if value is None else (value, value_type or winreg.REG_EXPAND_SZ)
    current = path_value(key)
    if current != expected:
        raise RuntimeError(f"Unexpected scratch PATH\nexpected {expected!r}\nfound    {current!r}")


def run_example(install, work, path):
    windows = Path(os.environ["SystemRoot"])
    env = {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "TEMP", "TMP")
           if key in os.environ}
    env["PATH"] = os.pathsep.join((str(windows / "System32"), str(windows), os.path.expandvars(path)))
    env["PATHEXT"] = ".COM;.EXE;.BAT;.CMD"
    cmd = windows / "System32" / "cmd.exe"
    resolved = run([cmd, "/d", "/c", "where hue"], work, env).splitlines()
    if not resolved or Path(resolved[0]).resolve() != install / "hue.exe":
        raise RuntimeError(f"hue did not resolve to the installed compiler: {resolved}")
    shutil.copyfile(install / "examples" / "hello" / "main.hue", work / "main.hue")
    run([cmd, "/d", "/c", "hue build main.hue --out hello.exe"], work, env)
    run([work / "hello.exe"], work, env)


def lifecycle(setup, registry_key, install, work, case):
    original = rf"%SystemRoot%\System32;{install} tools;C:\Hue Harness\Keep"
    if case == "preexisting":
        original += f';"{install}\\"'
        expected = original
    elif case == "missing":
        original = None
        expected = str(install)
    else:
        expected = f"{original};{install}"
    seed_path(registry_key, original)
    later_entry = r"C:\Hue Harness\Added Later"
    after_uninstall = None if original is None else f"{original};{later_entry}"
    log = work / "setup.log"
    uninstaller = install / "unins000.exe"
    try:
        run([setup, *SILENT, "/SP-", f"/DIR={install}", f"/LOG={log}"], work, log=log)
        expect_path(registry_key, expected, winreg.REG_SZ if original is None else winreg.REG_EXPAND_SZ)
        if case == "new":
            run([setup, *SILENT, "/SP-", f"/DIR={install}", f"/LOG={log}"], work, log=log)
            expect_path(registry_key, expected)
            run_example(install, work, expected)
        if original is not None:
            seed_path(registry_key, f"{expected};{later_entry}")
    finally:
        if uninstaller.is_file():
            log = work / f"uninstall-{case}.log"
            run([uninstaller, *SILENT, f"/LOG={log}"], work, log=log)
            finish_uninstall(log)
    expect_path(registry_key, after_uninstall)
    if (install / "hue.exe").exists():
        raise RuntimeError("Uninstall left the installed compiler in place")


def smoke(setup, test_key):
    match = re.fullmatch(re.escape(TEST_PREFIX) + r"\\([A-Za-z0-9_-]{1,40})", test_key)
    if not match:
        raise ValueError(f"Expected a unique scratch key under {TEST_PREFIX}")
    if file_description(setup) != f"Hue isolated test: {match[1]}":
        raise ValueError("The executable is not an isolated Hue installer for the requested key")
    if key_exists(test_key):
        raise ValueError(f"Scratch registry key already exists: {test_key}")
    had_test_prefix = key_exists(TEST_PREFIX)
    registry_key = test_key + r"\Environment"
    try:
        with tempfile.TemporaryDirectory(prefix="Hue installer smoke ") as temporary:
            sandbox = Path(temporary).resolve()
            work = sandbox / "user project"
            work.mkdir()
            lifecycle(setup, registry_key, sandbox / "first Hue install", work, "new")
            print("install, reinstall and uninstall preserved existing expandable PATH entries", flush=True)
            print("hue resolved from a process-only PATH and built and ran the installed example", flush=True)
            lifecycle(setup, registry_key, sandbox / "preexisting Hue install", work, "preexisting")
            print("uninstall preserved a preexisting quoted Hue PATH entry", flush=True)
            lifecycle(setup, registry_key, sandbox / "Hue with no PATH", work, "missing")
            print("uninstall restored the absence of a user PATH value", flush=True)
    finally:
        for key in (registry_key, test_key + r"\State", test_key):
            try:
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key)
            except FileNotFoundError:
                pass
        if not had_test_prefix:
            try:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, TEST_PREFIX) as handle:
                    subkeys, values, _ = winreg.QueryInfoKey(handle)
                if subkeys == values == 0:
                    winreg.DeleteKey(winreg.HKEY_CURRENT_USER, TEST_PREFIX)
            except FileNotFoundError:
                pass


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("setup", type=Path)
    parser.add_argument("test_key")
    args = parser.parse_args()
    smoke(args.setup.resolve(), args.test_key)
