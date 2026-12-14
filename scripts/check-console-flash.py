"""Count the console windows a command shows on Windows when it is started the
way AIDrive's background programs start: from a parent without a console.

The command runs with DETACHED_PROCESS (the watcher's flags) or, with
--parent no-window, with CREATE_NO_WINDOW (a hidden console). Every console
window that becomes visible while it runs is counted through a WinEvent hook,
so a window that flashes for a few milliseconds is still seen.

usage: python scripts/check-console-flash.py [--parent detached|no-window]
           [--stdin FILE] [--runs N] -- PROGRAM [ARGS...]
prints one line per run, e.g. "run 1: exit=0 windows=0", and exits 1 when any
run showed a window."""

import argparse
import ctypes
import ctypes.wintypes as wt
import subprocess
import sys
import threading
import time

DETACHED_PROCESS = 0x0000_0008
CREATE_NO_WINDOW = 0x0800_0000
EVENT_OBJECT_SHOW = 0x8002
WINEVENT_OUTOFCONTEXT = 0x0000
OBJID_WINDOW = 0
PM_REMOVE = 0x0001
CONSOLE_CLASSES = {"ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS"}

user32 = ctypes.WinDLL("user32", use_last_error=True)
WinEventProc = ctypes.WINFUNCTYPE(
    None, wt.HANDLE, wt.DWORD, wt.HWND, wt.LONG, wt.LONG, wt.DWORD, wt.DWORD
)
user32.SetWinEventHook.restype = wt.HANDLE
user32.SetWinEventHook.argtypes = [
    wt.DWORD, wt.DWORD, wt.HMODULE, WinEventProc, wt.DWORD, wt.DWORD, wt.DWORD
]


def class_name(hwnd):
    buf = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, buf, 256)
    return buf.value


class Watcher(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.shown = set()
        self.ready = threading.Event()
        self.stop = threading.Event()

    def run(self):
        def on_show(_hook, _event, hwnd, id_object, _child, _thread, _time):
            if id_object == OBJID_WINDOW and hwnd and class_name(hwnd) in CONSOLE_CLASSES:
                self.shown.add(hwnd)

        callback = WinEventProc(on_show)
        hook = user32.SetWinEventHook(
            EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, callback, 0, 0, WINEVENT_OUTOFCONTEXT
        )
        if not hook:
            raise ctypes.WinError(ctypes.get_last_error())
        self.ready.set()
        msg = wt.MSG()
        while not self.stop.is_set():
            while user32.PeekMessageW(ctypes.byref(msg), None, 0, 0, PM_REMOVE):
                user32.TranslateMessage(ctypes.byref(msg))
                user32.DispatchMessageW(ctypes.byref(msg))
            time.sleep(0.002)
        user32.UnhookWinEvent(hook)


def run_once(command, flags, stdin_bytes):
    watcher = Watcher()
    watcher.start()
    watcher.ready.wait(5)
    proc = subprocess.Popen(
        command,
        creationflags=flags,
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    proc.communicate(stdin_bytes, timeout=120)
    time.sleep(0.5)
    watcher.stop.set()
    watcher.join(5)
    return proc.returncode, len(watcher.shown)


def main():
    if sys.platform != "win32":
        sys.exit("Windows only")
    argv = sys.argv[1:]
    if "--" not in argv:
        sys.exit(__doc__)
    split = argv.index("--")
    parser = argparse.ArgumentParser()
    parser.add_argument("--parent", choices=["detached", "no-window"], default="detached")
    parser.add_argument("--stdin")
    parser.add_argument("--runs", type=int, default=1)
    options = parser.parse_args(argv[:split])
    command = argv[split + 1:]
    flags = DETACHED_PROCESS if options.parent == "detached" else CREATE_NO_WINDOW
    stdin_bytes = open(options.stdin, "rb").read() if options.stdin else b""
    flashed = False
    for n in range(1, options.runs + 1):
        code, windows = run_once(command, flags, stdin_bytes)
        print(f"run {n}: exit={code} windows={windows}")
        flashed |= windows > 0
    sys.exit(1 if flashed else 0)


if __name__ == "__main__":
    main()
