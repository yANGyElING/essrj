import ctypes
import json
import struct
import subprocess
import time
from ctypes import wintypes
from pathlib import Path

ROOT = Path.cwd()
RUN = ROOT / ".cargo-test-logs" / "sidebar-close-visual-run"
CONFIG = RUN / "config"
SHOTS = RUN / "shots"
SHOTS.mkdir(parents=True, exist_ok=True)
CONFIG.mkdir(parents=True, exist_ok=True)
(CONFIG / "config.json").write_text(
    json.dumps(
        {
            "gui_language": "zh-CN",
            "tab_bar_position": "left",
            "sidebar_auto_grouping": False,
            "sidebar_width": 280,
            "restore_session": False,
            "show_tray_icon": False,
            "install_cli_on_path": False,
            "check_for_updates": False,
            "auto_download_updates": False,
        },
        indent=2,
    ),
    encoding="utf-8",
)

try:
    ctypes.windll.shcore.SetProcessDpiAwareness(2)
except Exception:
    pass

exe = ROOT / "target" / "debug" / "tty7-app.exe"
proc = subprocess.Popen(
    [str(exe), "--config-dir", str(CONFIG)],
    cwd=str(ROOT),
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
user32 = ctypes.windll.user32
EnumWindows = user32.EnumWindows
EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)


def pid_of(hwnd):
    pid = wintypes.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def windows_for(pid):
    found = []

    def cb(hwnd, _):
        if pid_of(hwnd) == pid and user32.IsWindowVisible(hwnd):
            length = user32.GetWindowTextLengthW(hwnd)
            buf = ctypes.create_unicode_buffer(length + 1)
            user32.GetWindowTextW(hwnd, buf, length + 1)
            found.append((hwnd, buf.value))
        return True

    EnumWindows(EnumWindowsProc(cb), 0)
    return found


hwnd = None
title = ""
for _ in range(200):
    if proc.poll() is not None:
        raise SystemExit(f"app exited early: {proc.returncode}")
    wins = [item for item in windows_for(proc.pid) if item[1]]
    if wins:
        hwnd, title = wins[0]
        break
    time.sleep(0.1)
if hwnd is None:
    proc.terminate()
    raise SystemExit("no visible tty7 window")

user32.ShowWindow(hwnd, 9)
user32.SetWindowPos(hwnd, -1, 80, 60, 1100, 760, 0x0040)
try:
    user32.SetForegroundWindow(hwnd)
except Exception:
    pass
time.sleep(1.0)
rect = wintypes.RECT()
user32.GetWindowRect(hwnd, ctypes.byref(rect))
width, height = rect.right - rect.left, rect.bottom - rect.top


gdi32 = ctypes.windll.gdi32
screen = user32.GetDC(0)
mem = gdi32.CreateCompatibleDC(screen)
bitmap = gdi32.CreateCompatibleBitmap(screen, width, height)
gdi32.SelectObject(mem, bitmap)
gdi32.BitBlt(mem, 0, 0, width, height, screen, rect.left, rect.top, 0x00CC0020)


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


stride = width * 4
pixels = ctypes.create_string_buffer(stride * height)
header = BITMAPINFOHEADER(
    ctypes.sizeof(BITMAPINFOHEADER), width, height, 1, 32, 0, stride * height, 0, 0, 0, 0
)
gdi32.GetDIBits(mem, bitmap, 0, height, pixels, ctypes.byref(header), 0)
shot = SHOTS / "initial.bmp"
with shot.open("wb") as f:
    f.write(b"BM" + struct.pack("<IHHI", 14 + 40 + len(pixels), 0, 0, 54))
    f.write(bytes(header))
    f.write(pixels)
gdi32.DeleteObject(bitmap)
gdi32.DeleteDC(mem)
user32.ReleaseDC(0, screen)
print(
    json.dumps(
        {
            "pid": proc.pid,
            "hwnd": hwnd,
            "title": title,
            "rect": [rect.left, rect.top, rect.right, rect.bottom],
            "shot": str(shot),
            "config": str(CONFIG),
        },
        ensure_ascii=False,
    )
)
