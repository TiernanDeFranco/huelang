"""Windows-only native Unicode stdout/stderr oracle, in an isolated hidden console.
Usage: python tests/fixtures/windows_unicode_stdio/probe.py path/to/hue.exe
"""
import ctypes as c
import ctypes.wintypes as w
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SNOW = "\u2603"
SUPP = "\U00010437"
LONG = "A"*255 + SNOW + "B"*253 + SUPP + "Z"
STDOUT = LONG + "|" + SNOW + SUPP
STDERR = "E" + SNOW + SUPP + "!"

def child(exe, result_path):
    k = c.WinDLL("kernel32", use_last_error=True)
    class Coord(c.Structure):
        _fields_ = [("x", c.c_short), ("y", c.c_short)]
    class Rect(c.Structure):
        _fields_ = [("left", c.c_short), ("top", c.c_short), ("right", c.c_short), ("bottom", c.c_short)]
    class Info(c.Structure):
        _fields_ = [("size", Coord), ("cursor", Coord), ("attrs", w.WORD), ("window", Rect), ("maximum", Coord)]
    class Cell(c.Structure):
        _fields_ = [("ch", w.WORD), ("attrs", w.WORD)]
    k.GetStdHandle.restype = w.HANDLE
    k.GetConsoleMode.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
    k.GetConsoleProcessList.argtypes = [c.POINTER(w.DWORD), w.DWORD]
    k.GetConsoleScreenBufferInfo.argtypes = [w.HANDLE, c.POINTER(Info)]
    k.SetConsoleCursorPosition.argtypes = [w.HANDLE, Coord]
    k.FillConsoleOutputCharacterW.argtypes = [w.HANDLE, w.WCHAR, w.DWORD, Coord, c.POINTER(w.DWORD)]
    k.ReadConsoleOutputW.argtypes = [w.HANDLE, c.POINTER(Cell), Coord, Coord, c.POINTER(Rect)]
    k.WriteConsoleW.argtypes = [w.HANDLE, c.c_void_p, w.DWORD, c.POINTER(w.DWORD), c.c_void_p]
    pids = (w.DWORD*16)()
    n = k.GetConsoleProcessList(pids, 16)
    out = k.GetStdHandle(-11)
    mode = w.DWORD()
    # Never change the code page of an existing user/system console.
    assert n == 1 and pids[0] == os.getpid() and k.GetConsoleMode(out, c.byref(mode)), "not an isolated console"
    info = Info()
    assert k.GetConsoleScreenBufferInfo(out, c.byref(info))
    width = info.size.x
    rows = min(info.size.y, 16)
    assert width*rows > len(STDOUT+STDERR)+16
    def clear():
        count = w.DWORD()
        assert k.FillConsoleOutputCharacterW(out, " ", width*rows, Coord(0,0), c.byref(count))
        assert count.value == width*rows
        assert k.SetConsoleCursorPosition(out, Coord(0,0))
    def snapshot():
        cells = (Cell*(width*rows))()
        rect = Rect(0,0,width-1,rows-1)
        assert k.ReadConsoleOutputW(out, cells, Coord(width,rows), Coord(0,0), c.byref(rect))
        current = Info()
        assert k.GetConsoleScreenBufferInfo(out, c.byref(current))
        return [cell.ch for cell in cells], (current.cursor.x,current.cursor.y)
    old = k.GetConsoleOutputCP()
    try:
        assert k.SetConsoleOutputCP(437)
        clear()
        subprocess.run([exe], check=True, timeout=10)
        actual = snapshot()
        assert k.GetConsoleOutputCP()==437
        assert 0x2603 in actual[0], "snowman missing from native console"
        clear()
        # Same OS rendering oracle, including supplementary characters whose
        # legacy CHAR_INFO cell representation may contain U+FFFD.
        # The console's legacy cell API can place surrogate placeholders
        # differently depending on the WriteConsoleW call boundaries.
        # Independently specify the expected complete-scalar writes at the
        # deliberate 255/256-byte boundaries and the two Display(char) calls.
        segments=["A"*255, SNOW+"B"*253, SUPP+"Z|", SNOW, SUPP, STDERR]
        assert "".join(segments)==STDOUT+STDERR
        for segment in segments:
            raw = segment.encode("utf-16le")
            buffer = c.create_string_buffer(raw)
            count = w.DWORD()
            assert k.WriteConsoleW(out, buffer, len(raw)//2, c.byref(count), None)
            assert count.value == len(raw)//2
        oracle = snapshot()
        differences=[(i,a,b) for i,(a,b) in enumerate(zip(actual[0],oracle[0])) if a!=b]
        assert actual==oracle, ("console differs from direct WriteConsoleW",width,actual[1],oracle[1],differences[:30])
        Path(result_path).write_text(json.dumps({"console_cp":437,"cursor":actual[1],"direct_wide_oracle":True}),encoding="utf-8")
    finally:
        k.SetConsoleOutputCP(old)

def run(cli):
    assert sys.platform == "win32"
    cli = str(Path(cli).resolve())
    with tempfile.TemporaryDirectory(prefix="hue-console-oracle-") as tmp:
        root = Path(tmp)
        source = root/"main.hue"
        source.write_text(
            'use std::io::printing::print; use std::io::stdio;\n'
            + 'fn main()->i32{let p=#print["' + LONG + '|{}{}",\'' + SNOW + '\',\'' + SUPP + '\'];'
            + 'let e=stdio::write_error_text("' + STDERR + '");'
            + 'if p==0 && e.status==0 && e.bytes==' + str(len(STDERR.encode())) + '{0}else{1}}\n',
            encoding="utf-8")
        for backend in ["c", "cranelift"]:
            for release in [False,True]:
                exe=root/f"{backend}-{release}.exe"
                args=[cli,"build",str(source),"--backend",backend,"--out",str(exe),"--clean","--json"]
                if release:args.append("--release")
                subprocess.run(args,check=True,capture_output=True)
                redirected=subprocess.run([str(exe)],check=True,capture_output=True)
                assert redirected.stdout==STDOUT.encode() and redirected.stderr==STDERR.encode()
                result=root/"console.json"
                info=subprocess.STARTUPINFO()
                info.dwFlags|=subprocess.STARTF_USESHOWWINDOW
                info.wShowWindow=0
                proc=subprocess.run([sys.executable,__file__,"--child",str(exe),str(result)],
                    creationflags=subprocess.CREATE_NEW_CONSOLE,startupinfo=info,timeout=20)
                report=json.loads(result.read_text(encoding="utf-8"))
                assert proc.returncode==0, report
                print(backend,"release",release,"redirected exact",report)

if __name__=="__main__":
    if sys.argv[1]=="--child":
        try:child(sys.argv[2],sys.argv[3])
        except Exception:
            import traceback
            Path(sys.argv[3]).write_text(json.dumps({"error":traceback.format_exc()}),encoding="utf-8")
            raise
    else:run(sys.argv[1])
