"""The program itself on Windows: opened, used with keys and closed as a person
would, and looked at from the outside (the picture on the screen, the window,
the files). Tells what differs from what is expected; exit code 1 if anything.

Usage: python program_on_windows.py FOLDER_OF_THE_PROGRAM EMPTY_WORK_FOLDER

--pictures also prints small pictures of the screen, as base64 JPEG.
--only=many_at_once*10,killed: these parts alone, the first of them ten times.
Needs Pillow. The keys go to the window in front: leave the computer alone.
"""
import base64
import colorsys
import ctypes
import io
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
from ctypes import wintypes

from PIL import Image, ImageDraw, ImageGrab, PngImagePlugin

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.QueryFullProcessImageNameW.argtypes = [
    wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.K32GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
kernel32.GetProcessHandleCount.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
user32.GetGuiResources.argtypes = [wintypes.HANDLE, wintypes.DWORD]
for name in ("GetWindowRect", "GetClientRect", "ClientToScreen"):
    getattr(user32, name).argtypes = [wintypes.HWND, ctypes.c_void_p]
for name in ("IsWindowVisible", "IsIconic", "IsZoomed", "SetForegroundWindow", "BringWindowToTop"):
    getattr(user32, name).argtypes = [wintypes.HWND]
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND] + [ctypes.c_int] * 4 + [wintypes.UINT]
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetForegroundWindow.restype = wintypes.HWND
user32.WindowFromPoint.argtypes = [wintypes.POINT]
user32.WindowFromPoint.restype = wintypes.HWND
user32.GetAncestor.argtypes = [wintypes.HWND, wintypes.UINT]
user32.GetAncestor.restype = wintypes.HWND
user32.mouse_event.argtypes = [wintypes.DWORD] * 4 + [ctypes.c_size_t]
user32.keybd_event.argtypes = [wintypes.BYTE, wintypes.BYTE, wintypes.DWORD, ctypes.c_size_t]
user32.GetClipboardData.argtypes = [wintypes.UINT]
user32.GetClipboardData.restype = wintypes.HANDLE
user32.OpenClipboard.argtypes = [wintypes.HWND]
kernel32.GlobalLock.argtypes = kernel32.GlobalUnlock.argtypes = [wintypes.HANDLE]
kernel32.GlobalLock.restype = ctypes.c_void_p
Found = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

PICTURES = "--pictures" in sys.argv
ONLY = "".join(a.removeprefix("--only=") for a in sys.argv if a.startswith("--only="))
WINE = hasattr(ctypes.WinDLL("ntdll"), "wine_get_version")
ARGS = [a for a in sys.argv[1:] if not a.startswith("--")]
SOURCE, WORK = map(os.path.abspath, ARGS[:2])
APP = os.path.join(WORK, "app")
EXE = os.path.join(APP, "NoirView.exe")
DATA = os.path.join(APP, "data")
IMAGES = os.path.join(WORK, "images")
KEYS = {"left": 0x25, "right": 0x27, "escape": 0x1B, "delete": 0x2E, "enter": 0x0D, "f11": 0x7A,
        "tab": 0x09, "space": 0x20, "o": 0x4F, "g": 0x47, "s": 0x53, "i": 0x49, "c": 0x43, "t": 0x54, "z": 0x5A}
problems = []
started = time.time()
# (What cannot be told in the letters of the log is told as numbers.)
sys.stdout.reconfigure(errors="backslashreplace")


def say(text):
    print(f"[{time.time() - started:6.1f}] {text}", flush=True)


def check(right, text):
    say(("ok    " if right else "WRONG ") + text)
    if not right:
        problems.append(text)
    return right


def until(what, seconds=15.0):
    """What `what` gives once it gives something, and how long it took."""
    begin = time.time()
    while True:
        found = what()
        if found or time.time() - begin > seconds:
            return found, time.time() - begin
        time.sleep(0.05)


def program_of(pid):
    process = kernel32.OpenProcess(0x1000, False, pid)
    if not process:
        return ""
    size = wintypes.DWORD(1000)
    name = ctypes.create_unicode_buffer(1000)
    kernel32.QueryFullProcessImageNameW(process, 0, name, ctypes.byref(size))
    kernel32.CloseHandle(process)
    return name.value


def windows():
    """The program's windows on the screen: (window, process, title)."""
    found = []

    def one(window, _):
        if user32.IsWindowVisible(window):
            pid = wintypes.DWORD()
            user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
            if program_of(pid.value).lower().endswith("noirview.exe"):
                title = ctypes.create_unicode_buffer(300)
                user32.GetWindowTextW(window, title, 300)
                # (The window library has one more, empty and without a title.)
                if title.value:
                    found.append((window, pid.value, title.value))
        return True

    user32.EnumWindows(Found(one), 0)
    return found


def rect(window, client=False):
    r = wintypes.RECT()
    if not client:
        user32.GetWindowRect(window, ctypes.byref(r))
        return r.left, r.top, r.right, r.bottom
    user32.GetClientRect(window, ctypes.byref(r))
    corner = wintypes.POINT(0, 0)
    user32.ClientToScreen(window, ctypes.byref(corner))
    return corner.x, corner.y, corner.x + r.right, corner.y + r.bottom


def seen(window):
    screen = ImageGrab.grab().convert("RGB")
    left, top, right, bottom = rect(window, True)
    return screen.crop((max(left, 0), max(top, 0), min(right, screen.width), min(bottom, screen.height)))


def picture(name, window=None):
    if not PICTURES:
        return
    image = seen(window) if window else ImageGrab.grab().convert("RGB")
    image.thumbnail((900, 700))
    out = io.BytesIO()
    image.save(out, "JPEG", quality=60)
    text = base64.b64encode(out.getvalue()).decode()
    print(f"##[group]picture {name}")
    for at in range(0, len(text), 2000):
        print(f"PICTURE {name} {text[at:at + 2000]}")
    print("##[endgroup]", flush=True)


def colour(n):
    return tuple(int(255 * v) for v in colorsys.hsv_to_rgb(n / 12, 0.8, 0.9))


def shown(window):
    """The number of the image in the middle of the window, or None."""
    image = seen(window)
    if min(image.size) < 50:
        return None
    here = image.getpixel((image.width // 2, image.height * 2 // 5))
    for n in range(12):
        if max(abs(a - b) for a, b in zip(here, colour(n))) < 12:
            return n
    return None


def front(window):
    # Windows lets a program put a window in front only right after input.
    user32.keybd_event(0x12, 0, 0, 0)
    user32.keybd_event(0x12, 0, 2, 0)
    user32.BringWindowToTop(window)
    user32.SetForegroundWindow(window)
    time.sleep(0.05)


def in_front(window):
    """Whether the middle of the window is seen."""
    left, top, right, bottom = rect(window, True)
    middle = wintypes.POINT((left + right) // 2, top + (bottom - top) * 2 // 5)
    return user32.GetAncestor(user32.WindowFromPoint(middle), 2) == window


def mouse(window, x, y, *flags, turn=0):
    """The pointer at (x, y) of the window, from 0 to 1, then the buttons."""
    left, top, right, bottom = rect(window, True)
    user32.SetCursorPos(int(left + (right - left) * x), int(top + (bottom - top) * y))
    time.sleep(0.1)
    for flag in flags:
        user32.mouse_event(flag, 0, 0, turn & 0xFFFFFFFF, 0)
        time.sleep(0.03)


def key(window, name, times=1):
    if user32.GetForegroundWindow() != window:
        front(window)
    for _ in range(times):
        user32.keybd_event(KEYS[name], user32.MapVirtualKeyW(KEYS[name], 0), 0, 0)
        time.sleep(0.03)
        user32.keybd_event(KEYS[name], user32.MapVirtualKeyW(KEYS[name], 0), 2, 0)
        time.sleep(0.03)


class KeyInput(ctypes.Structure):
    _fields_ = [("kind", wintypes.DWORD), ("gap", wintypes.DWORD), ("key", wintypes.WORD), ("scan", wintypes.WORD),
                ("flags", wintypes.DWORD), ("time", wintypes.DWORD), ("extra", ctypes.c_size_t),
                ("room", ctypes.c_byte * 8)]


def write(text):
    """Written as a keyboard would, whatever letters its layout has."""
    for letter in text:
        for up in (0, 2):
            one = KeyInput(1, 0, 0, ord(letter), 4 | up, 0, 0)
            if user32.SendInput(1, ctypes.byref(one), ctypes.sizeof(one)) != 1:
                raise ctypes.WinError(ctypes.get_last_error())
        time.sleep(0.01)


def with_ctrl(window, name):
    front(window)
    user32.keybd_event(0x11, user32.MapVirtualKeyW(0x11, 0), 0, 0)
    time.sleep(0.05)
    key(window, name)
    user32.keybd_event(0x11, user32.MapVirtualKeyW(0x11, 0), 2, 0)


def image(n):
    return os.path.join(IMAGES, f"p{n:02}.png")


def make(path, n):
    made = Image.new("RGB", (1600, 1000), colour(n))
    ImageDraw.Draw(made).rectangle((40, 40, 300, 200), fill="white")
    made.save(path)


starts, programs = [], []


def traces(since=0):
    return [open(p, errors="replace").read() for p in starts[since:]]


def start(*args):
    env = dict(os.environ, NOIRVIEW_WATCH_CONTROL=os.path.join(WORK, "watch"), NOIRVIEW_FRAME_TRACE="1")
    # (Each its own: programs that write into one file write over each other.)
    log = open(os.path.join(WORK, f"trace-{len(starts):03}.txt"), "wb")
    starts.append(log.name)
    programs.append(subprocess.Popen([EXE, *args], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env))
    return programs[-1]


def ended():
    """How the program that was started last ended, if it did."""
    code = programs[-1].poll()
    if code is not None:
        say(f"      it ended with {code} ({code & 0xFFFFFFFF:#010x})")
        for line in open(starts[-1], errors="replace").read().splitlines()[-12:]:
            print("      told:", line)
    return code


def shows(n, what, seconds=15.0, window=None):
    right, took = until(lambda: any(shown(w) == n for w, _, _ in windows() if window in (None, w)), seconds)
    check(right, f"{what}: image {n} is shown ({took:.1f} s)" if right else
          f"{what}: image {n} is not shown, but {[(t, shown(w)) for w, _, t in windows()]}")
    if not right:
        ended()
    return right


def close(expected=0):
    left = windows()
    for window, _, _ in left:
        user32.PostMessageW(window, 0x10, 0, 0)
    gone, took = until(lambda: not windows(), 20)
    check(gone, f"{len(left)} window(s) closed in {took:.1f} s")
    if not gone:
        picture("not-closed")
        for window, _, _ in windows():
            front(window)
            time.sleep(0.5)
            picture(f"not-closed-{window}", window)
    ended, took = until(lambda: not running(), 20)
    check(ended, f"the program ended {took:.1f} s later")
    for name in ("noirview-error.txt",):
        path = os.path.join(DATA, name)
        if os.path.exists(path):
            say(f"      {name}: {open(path, errors='replace').read()[:600]}")


def running():
    out = subprocess.run(["tasklist", "/fi", "imagename eq NoirView.exe", "/fo", "csv", "/nh"],
                         capture_output=True, text=True).stdout
    return "noirview" in out.lower()


def notes():
    """What the starts have left of the graphics: none if OpenGL works."""
    names = sorted(os.listdir(DATA)) if os.path.isdir(DATA) else []
    # (A window has its mark for a moment as it starts.)
    return [n for n in names if n.startswith(("backend-failed", "opengl"))]


def cpu_time(pid):
    process = kernel32.OpenProcess(0x1000, False, pid)
    times = [wintypes.FILETIME() for _ in range(4)]
    kernel32.GetProcessTimes(process, *map(ctypes.byref, times))
    kernel32.CloseHandle(process)
    return sum(t.dwHighDateTime << 32 | t.dwLowDateTime for t in times[2:]) / 1e7


class Memory(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t) for name in (
            "peak", "now", "peak_paged", "paged", "peak_nonpaged", "nonpaged", "pagefile", "peak_pagefile", "own")]


def held(pid):
    """What the program holds: megabytes of memory of its own, handles, and
    Windows' drawing (GDI) and window objects."""
    process = kernel32.OpenProcess(0x400, False, pid)
    memory, handles = Memory(ctypes.sizeof(Memory)), wintypes.DWORD()
    kernel32.K32GetProcessMemoryInfo(process, ctypes.byref(memory), memory.size)
    kernel32.GetProcessHandleCount(process, ctypes.byref(handles))
    drawing = [user32.GetGuiResources(process, kind) for kind in (0, 1)]
    kernel32.CloseHandle(process)
    # (Wine tells of the memory in use only.)
    return (memory.own or memory.now) >> 20, handles.value, *drawing


def fresh():
    shutil.rmtree(DATA, ignore_errors=True)


class DisplayMode(ctypes.Structure):
    _fields_ = [("name", wintypes.WCHAR * 32), ("versions", wintypes.WORD * 2), ("size", wintypes.WORD),
                ("extra", wintypes.WORD), ("fields", wintypes.DWORD), ("place", ctypes.c_byte * 16),
                ("print", ctypes.c_short * 5), ("form", wintypes.WCHAR * 32), ("dots", wintypes.WORD),
                ("bits", wintypes.DWORD), ("width", wintypes.DWORD), ("height", wintypes.DWORD),
                ("more", wintypes.DWORD * 10)]


def larger_screen():
    """The parts after the first start click places of a window of 1270 x 800."""
    for width, height in ((1920, 1080), (1600, 1200), (1280, 1024)):
        if user32.GetSystemMetrics(0) >= 1280 and user32.GetSystemMetrics(1) >= 820:
            break
        mode = DisplayMode(size=ctypes.sizeof(DisplayMode))
        user32.EnumDisplaySettingsW(None, -1, ctypes.byref(mode))
        mode.width, mode.height, mode.fields = width, height, 0x180000
        say(f"      screen {width} x {height}: {user32.ChangeDisplaySettingsW(ctypes.byref(mode), 0)}")
        time.sleep(2)
    say(f"screen {user32.GetSystemMetrics(0)} x {user32.GetSystemMetrics(1)}")


def first_start():
    say("== the first start, with an image")
    # (Without the place a window was left at: only where nobody else uses it.)
    stored = os.path.join(os.environ.get("APPDATA", ""), "NoirView", "data", "app.ron")
    first = (WINE or os.environ.get("GITHUB_ACTIONS")) and not ONLY
    if first and os.path.exists(stored):
        os.remove(stored)
    start(image(3))
    if not shows(3, "started with an image", 60):
        picture("first-start")
        # (Ended by the graphics: the next start takes others.)
        start(image(3))
        shows(3, "started again", 60)
        say(f"      graphics: {graphics()}; {notes()}")
        picture("started-again")
        close()
        return False
    time.sleep(1.5)
    found = windows()
    check(len(found) == 1, f"one window: {found}")
    window, pid, _ = found[0]
    say(f"      graphics: {graphics()}; {notes()}")
    picture("first-start", window)
    if first:
        room = wintypes.RECT()
        user32.SystemParametersInfoW(0x30, 0, ctypes.byref(room), 0)
        room, at = (room.left, room.top, room.right, room.bottom), rect(window)
        check(at[0] >= room[0] and at[1] >= room[1] and at[2] <= room[2] and at[3] <= room[3],
              f"all of the first window is on the screen: {at} in {room}")
    key(window, "right")
    shows(4, "the next image", 5)
    key(window, "left", 2)
    shows(2, "two back", 5)

    before = rect(window)
    key(window, "f11")
    screen = (0, 0, user32.GetSystemMetrics(0), user32.GetSystemMetrics(1))
    full, took = until(lambda: rect(window) == screen, 5)
    check(full, f"fullscreen fills the screen ({took:.1f} s): {rect(window)} of {screen}")
    shows(2, "fullscreen", 5)
    time.sleep(1)
    picture("fullscreen")
    key(window, "f11")
    back, took = until(lambda: rect(window) == before, 5)
    check(back, f"the window is back where it was ({took:.1f} s): {rect(window)}, before {before}")
    shows(2, "after fullscreen", 5)

    user32.ShowWindow(window, 3)
    until(lambda: user32.IsZoomed(window), 5)
    shows(2, "maximized", 5)
    time.sleep(0.5)
    picture("maximized", window)
    user32.ShowWindow(window, 6)
    time.sleep(1.5)
    user32.ShowWindow(window, 9)
    front(window)
    shows(2, "back from minimized", 5)
    user32.ShowWindow(window, 9)
    time.sleep(0.5)
    for width, height in ((900, 600), (820, 560), (1000, 700)):
        user32.SetWindowPos(window, None, 10, 10, width, height, 4)
        shows(2, f"resized to {width} x {height}", 5)
        time.sleep(0.3)
        now = seen(window)
        corners = {now.getpixel((x, y)) for x in (1, now.width - 2) for y in (1, now.height - 2)}
        check(all(0 < max(c) < 60 for c in corners), f"drawn to its corners: {corners}")
    picture("resized", window)

    key(window, "g")
    time.sleep(2)
    picture("grid", window)
    colours = {n for x in range(0, 20) for y in range(0, 20)
               for n in [near(seen_at(window, x / 20, y / 20))] if n is not None}
    check(len(colours) >= 8, f"the grid shows the images: {sorted(colours)}")
    make(os.path.join(IMAGES, "p02b.png"), 2)
    time.sleep(2)
    key(window, "g")
    shows(2, "back from the grid", 5)
    key(window, "right")
    time.sleep(0.7)
    key(window, "right")
    shows(3, "past an image that has just come", 5)
    os.remove(os.path.join(IMAGES, "p02b.png"))

    key(window, "s")
    time.sleep(1.5)
    picture("settings", window)
    check(shown(window) is None, "Settings opens")
    key(window, "escape")
    shows(3, "Settings closed", 5)

    time.sleep(4)
    used, begin = cpu_time(pid), time.time()
    time.sleep(8)
    share = (cpu_time(pid) - used) / (time.time() - begin)
    check(share < 0.05, f"at rest it uses {share * 100:.1f} % of a processor core")
    close()
    return True


LEFT, RIGHT, WHEEL = (2, 4), (8, 16), 0x800


def with_the_mouse():
    say("== the mouse, Windows' own dialogs, changes by other programs")
    start(image(5))
    if not shows(5, "started", 30):
        return
    time.sleep(1)
    window, pid, _ = windows()[0]
    front(window)
    # (Up is the next image, unless the settings say otherwise.)
    mouse(window, 0.5, 0.5, WHEEL, turn=120)
    shows(6, "the wheel up", 5)
    mouse(window, 0.5, 0.5, WHEEL, turn=-120)
    shows(5, "the wheel down", 5)
    for _ in range(4):
        mouse(window, 0.5, 0.5, WHEEL, turn=120)
    shows(9, "the wheel up four times", 5)

    before = rect(window)
    mouse(window, 0.5, 0.5, *LEFT, *LEFT)
    full, took = until(lambda: rect(window)[:2] == (0, 0) and rect(window) != before, 5)
    check(full, f"a double click makes it fullscreen ({took:.1f} s)")
    time.sleep(1)
    mouse(window, 0.5, 0.5, *LEFT, *LEFT)
    back, took = until(lambda: rect(window) == before, 5)
    check(back, f"another brings the window back ({took:.1f} s): {rect(window)}, before {before}")
    shows(9, "after that", 5)

    time.sleep(1)
    mouse(window, 0.3, 0.3, *RIGHT)
    time.sleep(1)
    picture("menu", window)
    key(window, "escape")
    time.sleep(0.5)
    shows(9, "the menu closed", 5)

    key(window, "o")
    dialog, took = until(lambda: [w for w in windows() if w[0] != window], 20)
    check(dialog, f"Open brings Windows' own dialog ({took:.1f} s): {[t for _, _, t in dialog or []]}")
    time.sleep(2)
    picture("open")
    if dialog:
        key(dialog[0][0], "escape")
        gone, took = until(lambda: len(windows()) == 1, 10)
        check(gone, f"the dialog closed ({took:.1f} s)")
    key(window, "left")
    shows(8, "browsing after the dialog", 5)

    # Other programs: the image shown renamed, the next one deleted.
    os.rename(image(8), image(8).replace("p08", "p08 renamed äö"))
    os.remove(image(9))
    time.sleep(2.5)
    shows(8, "the image shown was renamed", 5)
    key(window, "right")
    shows(10, "past a deleted one", 5)
    make(image(9), 9)
    os.rename(image(8).replace("p08", "p08 renamed äö"), image(8))
    time.sleep(2.5)
    key(window, "left")
    shows(9, "one come back", 5)

    key(window, "space")
    first = shown(window)
    moved, took = until(lambda: shown(window) not in (first, None), 40)
    check(moved, f"the slideshow goes on ({took:.1f} s)")
    picture("slideshow", window)
    key(window, "space")
    time.sleep(1)

    user32.ShowWindow(window, 6)
    time.sleep(3)
    used, begin = cpu_time(pid), time.time()
    time.sleep(6)
    share = (cpu_time(pid) - used) / (time.time() - begin)
    check(share < 0.05, f"minimized it uses {share * 100:.1f} % of a processor core")
    user32.ShowWindow(window, 9)
    close()


def opened_by_the_dialog():
    say("== a folder chosen in Windows' own dialog")
    folder = os.path.join(WORK, "another folder äö (2)")
    os.makedirs(folder, exist_ok=True)
    for n in (2, 5, 11):
        make(os.path.join(folder, f"q{n:02}.png"), n)
    start(image(4))
    if not shows(4, "started", 30):
        return
    time.sleep(1)
    window = windows()[0][0]
    for times in ("once", "again"):
        key(window, "o")
        dialog, _ = until(lambda: [w for w in windows() if w[0] != window], 20)
        if not check(dialog, f"{times}: the dialog is there"):
            break
        time.sleep(2)
        # (Alt, which `front` presses, would take the first letter.)
        if user32.GetForegroundWindow() != dialog[0][0]:
            front(dialog[0][0])
            user32.keybd_event(0x12, 0, 0, 0)
            user32.keybd_event(0x12, 0, 2, 0)
        # (The field for the folder's name has the keyboard as it opens.)
        write(folder if times == "once" else IMAGES)
        time.sleep(0.5)
        picture(f"written-{times}")
        key(dialog[0][0], "enter")
        gone, took = until(lambda: len(windows()) == 1, 4)
        if not gone:  # (Windows can go to the folder first, and take it then.)
            picture(f"entered-{times}")
            key(dialog[0][0], "enter")
            gone, took = until(lambda: len(windows()) == 1, 10)
        check(gone, f"{times}: the dialog closed ({took:.1f} s)")
        shows(2 if times == "once" else 0, f"{times}: the folder's first image", 10)
        key(window, "right")
        shows(5 if times == "once" else 1, f"{times}: the next one", 5)
    close()
    start()
    shows(1, "started again without an image", 30)
    close()


def settings(**changed):
    """Changed in the program's own file while it is closed."""
    library = sqlite3.connect(os.path.join(DATA, "library.sqlite3"))
    state = json.loads(library.execute("SELECT header FROM app_state").fetchone()[0])
    state["settings"].update(changed)
    library.execute("UPDATE app_state SET header=?", (json.dumps(state),))
    library.commit()
    library.close()


def moving():
    say("== all of a folder moved to another")
    folder, there = os.path.join(WORK, "move from"), os.path.join(WORK, "moved äö")
    for name in (folder, there):
        shutil.rmtree(name, ignore_errors=True)
        os.makedirs(name)
    for n in range(8):
        make(os.path.join(folder, f"m{n:02}.png"), n)
    settings(destination=there)
    start(os.path.join(folder, "m03.png"))
    if not shows(3, "started", 30):
        return
    window = windows()[0][0]
    user32.SetWindowPos(window, None, 0, 0, 1270, 800, 4)
    time.sleep(1)
    key(window, "g")
    time.sleep(2)
    mouse(window, 0.5, 0.95)
    time.sleep(1)
    picture("move-grid", window)
    # Move, and Move images of what it asks.
    data = [open(os.path.join(folder, f"m{n:02}.png"), "rb").read() for n in range(8)]
    mouse(window, 0.788, 0.947, *LEFT)
    time.sleep(1)
    picture("move-asked", window)
    mouse(window, 0.363, 0.617, *LEFT)
    done, took = until(lambda: len(os.listdir(there)) == 8 and not os.listdir(folder), 20)
    check(done, f"all moved ({took:.1f} s): {sorted(os.listdir(there))}, left {os.listdir(folder)}")
    now = [open(os.path.join(there, name), "rb").read() for name in sorted(os.listdir(there))]
    check(now == data, "the images are what they were")
    time.sleep(2)
    picture("moved", window)
    close()


def deleting():
    say("== deleted, restored and marked")
    start(image(7))
    if not shows(7, "started", 30):
        return
    time.sleep(1.5)
    window = windows()[0][0]

    def answer(what):
        """The question's first button, by the keyboard."""
        asked, _ = until(lambda: shown(window) is None, 5)
        time.sleep(0.3)
        picture(what.replace(" ", "-"), window)
        key(window, "tab")
        time.sleep(0.2)
        key(window, "enter")
        check(asked, f"{what}: asked first")

    data = open(image(7), "rb").read()
    key(window, "delete")
    answer("deleting")
    gone, took = until(lambda: not os.path.exists(image(7)), 15)
    if gone or not WINE:
        check(gone, f"the image is gone from its folder ({took:.1f} s)")
        shows(8, "the next one", 5)
        key(window, "left")
        shows(6, "the deleted one is passed", 5)
        with_ctrl(window, "z")
        answer("restoring")
        back, took = until(lambda: os.path.exists(image(7)), 15)
        check(back and open(image(7), "rb").read() == data, f"it is back as it was ({took:.1f} s)")
    else:
        # (Wine has a Recycle Bin on its own drive only.)
        say("      not deleted here")
        key(window, "escape")
    shows(7, "the restored one", 5)
    # Marked with the bar's heart: the mark goes into the file, too.
    user32.SetWindowPos(window, None, 10, 10, 1000, 700, 4)
    time.sleep(0.5)
    mouse(window, 0.5, 0.99)
    time.sleep(1.5)
    picture("toolbar", window)
    mouse(window, 0.322, 0.909, *LEFT)
    time.sleep(0.5)
    # Favorite, of what it offers.
    mouse(window, 0.196, 0.81, *LEFT)
    time.sleep(0.5)
    picture("marked", window)
    marked, took = until(lambda: b"Rating" in open(image(7), "rb").read(), 10)
    check(marked, f"the mark is in the file ({took:.1f} s)")
    shows(7, "after the mark", 5)
    key(window, "right", 3)
    shows(10, "three presses at once", 5)
    close()


def seen_at(window, x, y, kept={}):
    if kept.get("at", 0) < time.time() - 1 or kept.get("window") != window:
        kept.update(at=time.time(), window=window, image=seen(window))
    now = kept["image"]
    return now.getpixel((int(now.width * x), int(now.height * y)))


def near(here):
    for n in range(12):
        if max(abs(a - b) for a, b in zip(here, colour(n))) < 12:
            return n
    return None


def second_start():
    say("== started without an image")
    before = notes()
    start()
    if shows(3, "the last image again", 30):
        time.sleep(1)
        picture("second-start", windows()[0][0])
    check(notes() == before, f"graphics as before: {notes() or 'OpenGL'}")
    close()


def closed_while_starting():
    say("== closed as soon as the window is there")
    before = notes()
    for wait in (0, 0.05, 0.2, 0.5):
        start(image(5))
        found, took = until(windows, 30)
        time.sleep(wait)
        for window, _, _ in found or []:
            user32.PostMessageW(window, 0x10, 0, 0)
        gone, _ = until(lambda: not running(), 20)
        check(gone, f"a window {took:.1f} s old closed after {wait} s: {notes()}")
    start(image(6))
    shows(6, "started after that", 30)
    time.sleep(1)
    check(notes() == before, f"graphics as before: {notes() or 'OpenGL'}, before {before or 'OpenGL'}")
    picture("after-quick-closing", (windows() or [[None]])[0][0])
    close()


def many_at_the_very_first(rounds=5, count=4):
    say(f"== {count} images opened at once, when NoirView has never been used")
    kept = DATA + "-before"
    os.rename(DATA, kept)
    for n in range(rounds):
        first = len(starts)
        for which in range(count):
            start(image(which))
        there, took = until(lambda: len(windows()) == count, 60)
        until(lambda: all("library ready" in t for t in traces(first)), 20)
        read = sum("persistence=true" in t for t in traces(first))
        check(there and read == count, f"{read} of {count} windows read the library ({took:.1f} s)")
        if n == 0:
            time.sleep(1)
            picture("very-first")
        close()
        if n + 1 < rounds:
            shutil.rmtree(DATA)
    shutil.rmtree(DATA)
    os.rename(kept, DATA)


def many_at_once(count=4):
    say(f"== {count} images opened at the same time")
    before = notes()
    given = {start(image(n)).pid: n for n in range(count)}
    there, took = until(lambda: len(windows()) == count, 60)
    check(there, f"{len(windows())} windows of {count} ({took:.1f} s)")
    time.sleep(6)
    # Each to the front in turn.
    for window, pid, _ in windows():
        raised = user32.SetWindowPos(window, wintypes.HWND(-1), 0, 0, 0, 0, 3)
        if not until(lambda: in_front(window), 2)[0]:
            say(f"      the window of image {given.get(pid)} did not come to the front "
                f"({raised}, {ctypes.get_last_error()}), asked again")
            front(window)
        # (Drawing can be slow without a graphics card.)
        right, took = until(lambda: shown(window) == given.get(pid), 5)
        check(right, f"the window of image {given.get(pid)} shows {shown(window)} "
              f"({took:.1f} s, in front: {in_front(window)})")
        if not right:
            picture(f"many-{given.get(pid)}")
        user32.SetWindowPos(window, wintypes.HWND(-2), 0, 0, 0, 0, 3)
    picture("many")
    pids = [pid for _, pid, _ in windows()]
    used, begin = [cpu_time(p) for p in pids], time.time()
    time.sleep(10)
    shares = [(cpu_time(p) - u) / (time.time() - begin) for p, u in zip(pids, used)]
    check(sum(shares) < 0.1, "at rest they use "
          f"{' + '.join(f'{share * 100:.1f}' for share in shares)} % of a processor core")
    check(notes() == before, f"graphics as before: {notes() or 'OpenGL'}, before {before or 'OpenGL'}")
    close()


def long_use(rounds=12):
    """The same things over and over: nothing the program holds grows."""
    say("== used for long")
    start(image(0))
    if not shows(0, "started", 60):
        return
    window, pid, _ = windows()[0]
    before = []
    for n in range(rounds):
        key(window, "right", 60)
        key(window, "left", 12)
        for name in ("g", "g", "s", "escape", "f11", "f11", "i", "i"):
            key(window, name)
            time.sleep(0.4)
        for size in ((900, 600), (1100, 700)):
            user32.SetWindowPos(window, None, 0, 0, *size, 4)
            time.sleep(0.3)
        user32.ShowWindow(window, 6)
        time.sleep(0.3)
        user32.ShowWindow(window, 9)
        time.sleep(0.5)
        with_ctrl(window, "c")
        time.sleep(1)
        before.append(held(pid))
        say("      {} MB, {} handles, {} drawing and {} window objects".format(*before[-1]))
        if not check(windows(), "it is still there"):
            return ended()
    # (Caches fill during the first rounds.)
    (memory, *things), (memory_then, *things_then) = before[-1], before[rounds // 2]
    check(memory < memory_then + 60 and all(a < b + 25 for a, b in zip(things, things_then)),
          f"nothing grows: {before[rounds // 2]} after {rounds // 2 + 1} rounds, {before[-1]} after {rounds}")
    close()


def graphics():
    """The graphics that the last start ended up with, in its own words."""
    # (One that could not use its graphics starts another, with the same file.)
    text = traces(-1)[0]
    return text.rsplit("graphics ", 1)[-1].splitlines()[0] if "graphics " in text else "?"


def other_graphics():
    say("== other graphics chosen")
    for choice in ("dx12", "vulkan", "opengl", ""):
        with open(os.path.join(DATA, "display.json"), "w") as f:
            json.dump({"low_latency": True, "backend": choice, "remember_window": True}, f)
        start(image(9))
        if shows(9, f"with {choice or 'the automatic choice'}", 60):
            time.sleep(1)
            say(f"      {graphics()}; {notes()}")
            window = windows()[0][0]
            key(window, "right")
            shows(10, "the next image", 5)
            user32.SetWindowPos(window, None, 10, 10, 900, 600, 4)
            shows(10, "resized", 5)
            time.sleep(0.5)
            picture(f"with-{choice or 'automatic'}", window)
        close()


def text_copied():
    """The text on the clipboard, or None."""
    if not user32.OpenClipboard(None):
        return None
    try:
        data = user32.GetClipboardData(13)
        at = kernel32.GlobalLock(data) if data else None
        text = ctypes.wstring_at(at) if at else None
        if at:
            kernel32.GlobalUnlock(data)
        return text
    finally:
        user32.CloseClipboard()


def copied():
    """The files or the image on the clipboard, or None."""
    try:
        return ImageGrab.grabclipboard()
    except OSError:  # Held by another program for a moment.
        return None


def copying():
    say("== copied to the clipboard")
    folder = os.path.join(WORK, "copied äö")
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, "with a prompt 日本.png")
    words = PngImagePlugin.PngInfo()
    words.add_itxt("parameters", "a castle, äö 日本\nNegative prompt: blurry, low\n"
                   "Steps: 20, Sampler: Euler a, CFG scale: 7, Seed: 1234567, Size: 1600x1000")
    Image.new("RGB", (1600, 1000), colour(6)).save(path, pnginfo=words)
    start(path)
    if not shows(6, "started", 30):
        return
    time.sleep(1)
    window = windows()[0][0]
    user32.SetWindowPos(window, None, 0, 0, 1280, 880, 4)
    time.sleep(1)
    front(window)

    def choose(down):
        """The menu's row that is so far below the pointer."""
        left, top, right, bottom = rect(window, True)
        mouse(window, 0.3, 0.1, *RIGHT)
        time.sleep(0.6)
        picture(f"copy-{down}", window)
        mouse(window, 0.3 + 40 / (right - left), 0.1 + down / (bottom - top), *LEFT)

    def told(right, down):
        """What the program says, when nothing was copied."""
        if not right:
            picture(f"not-copied-{down}", window)
        return right

    choose(277)
    files, took = until(lambda: isinstance(copied(), list) and copied(), 5)
    check(files and [os.path.normcase(f) for f in files] == [os.path.normcase(path)],
          f"Copy file ({took:.1f} s): {files}")
    choose(303)
    there, took = until(lambda: isinstance(copied(), Image.Image) and copied(), 3)
    check(told(there, 303) and there.size == (1600, 1000) and there.convert("RGB").getpixel((800, 500)) == colour(6),
          f"Copy image ({took:.1f} s): {there and (there.size, there.getpixel((800, 500)))}, is {colour(6)}")
    for down, name, wanted in ((159, "positive prompt", "a castle, äö 日本"), (185, "negative prompt", "blurry, low"),
                               (211, "seed", "1234567")):
        choose(down)
        right, took = until(lambda: text_copied() == wanted, 1.5)
        check(told(right, down), f"Copy {name} ({took:.1f} s): {text_copied()!r}")
    # Held by another program for longer than the copying waits: told, and no harm.
    if user32.OpenClipboard(None):
        choose(277)
        time.sleep(1)
        picture("copy-held", window)
        user32.CloseClipboard()
    choose(277)
    files, took = until(lambda: isinstance(copied(), list) and copied(), 5)
    check(files, f"Copy file after that ({took:.1f} s)")
    close()


DRAG = """
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.StartPosition = 'Manual'; $form.TopMost = $true; $form.Text = 'drag from here'
$form.Location = '780,480'; $form.Size = '220,180'
$form.Add_MouseDown({
    $files = New-Object Collections.Specialized.StringCollection
    $env:DRAGGED.Split('|') | ForEach-Object { [void]$files.Add($_) }
    $data = New-Object Windows.Forms.DataObject
    $data.SetFileDropList($files)
    Write-Host ('dropped: ' + $form.DoDragDrop($data, 'Copy, Move, Link'))
    $form.Close()
})
[Windows.Forms.Application]::Run($form)
"""


def titled(title):
    user32.FindWindowW.restype = wintypes.HWND
    return user32.FindWindowW(None, title)


def dropped():
    say("== dragged from another window and dropped")
    if WINE:
        say("      not here: another program's drag needs .NET")
        return
    folder = os.path.join(WORK, "dropped äö")
    os.makedirs(folder, exist_ok=True)
    for n in (1, 4, 7):
        make(os.path.join(folder, f"d{n:02}.png"), n)
    start(image(2))
    if not shows(2, "started", 30):
        return
    time.sleep(1)
    window = windows()[0][0]
    user32.SetWindowPos(window, None, 0, 0, 760, 560, 4)
    time.sleep(1)

    def drop(what, *paths):
        source = subprocess.Popen(["powershell", "-NoProfile", "-Sta", "-Command", DRAG],
                                  env=dict(os.environ, DRAGGED="|".join(paths)))
        there, _ = until(lambda: titled("drag from here"), 40)
        if not check(there, f"{what}: the other window is there"):
            source.kill()
            return
        time.sleep(1)
        left, top, right, bottom = rect(window, True)
        user32.SetCursorPos(890, 590)
        time.sleep(0.2)
        user32.mouse_event(2, 0, 0, 0, 0)
        for step in range(21):
            time.sleep(0.05)
            user32.SetCursorPos(*(int(a + (b - a) * step / 20) for a, b in
                                  ((890, (left + right) // 2), (590, (top + bottom) // 2))))
            if step == 19:
                time.sleep(0.5)
                picture(f"drag-{what.replace(' ', '-')}")
        time.sleep(0.2)
        user32.mouse_event(4, 0, 0, 0, 0)
        try:
            source.wait(10)
        except subprocess.TimeoutExpired:
            check(False, f"{what}: the other window did not let go")
            source.kill()

    drop("an image", image(9))
    shows(9, "an image dropped", 10)
    key(window, "left")
    shows(8, "the one before it in its folder", 5)
    drop("a folder", folder)
    shows(1, "a folder dropped", 10)
    key(window, "right")
    shows(4, "the next one in it", 5)
    drop("two images", image(10), image(11))
    time.sleep(3)
    say(f"      two images dropped: image {shown(window)} is shown")
    picture("two-dropped", window)
    check(all(os.path.exists(p) for p in (image(9), image(10), image(11), folder)), "all are where they were")
    close()


def on_the_screen(window):
    """How much of the window's title bar can be taken hold of."""
    left, top, right, _ = rect(window)
    across = min(right, user32.GetSystemMetrics(0)) - max(left, 0)
    return top >= -10 and top < user32.GetSystemMetrics(1) - 30 and across > 100


def place():
    say("== the window's place kept over a restart")

    def again(what, end=close):
        end()
        start(image(3))
        if not shows(3, what, 30):
            picture(what.replace(" ", "-"))
        time.sleep(1)
        found = windows()
        return found[0][0] if found else None

    start(image(3))
    if not shows(3, "started", 30):
        return
    time.sleep(1)
    window = windows()[0][0]
    user32.SetWindowPos(window, None, 60, 70, 820, 610, 4)
    time.sleep(1)
    put = rect(window)
    window = again("moved and closed")
    check(rect(window) == put, f"it opens where it was: {rect(window)}, was {put}")

    user32.ShowWindow(window, 3)
    time.sleep(1)
    window = again("maximized and closed")
    check(user32.IsZoomed(window), f"it opens maximized: {rect(window)}")
    user32.ShowWindow(window, 9)
    time.sleep(1)
    check(rect(window) == put, f"then restored it is where it was: {rect(window)}, was {put}")

    user32.ShowWindow(window, 6)
    time.sleep(1)
    window = again("minimized and closed")
    check(not user32.IsIconic(window) and on_the_screen(window),
          f"it opens on the screen: {rect(window)}, was {put}")
    user32.SetWindowPos(window, None, *put[:2], put[2] - put[0], put[3] - put[1], 4)
    time.sleep(1)

    key(window, "f11")
    full, _ = until(lambda: rect(window)[:2] == (0, 0), 5)
    time.sleep(1)
    window = again("closed in fullscreen")
    say(f"      fullscreen {bool(full)}, then {rect(window)}")
    check(on_the_screen(window), "it opens on the screen")
    if rect(window)[:2] == (0, 0):
        key(window, "f11")
        time.sleep(1)
        check(on_the_screen(window) and rect(window)[:2] != (0, 0), f"out of fullscreen: {rect(window)}")

    # As left on a screen that is no longer there.
    for x, y in ((-2500, 80), (5000, 80), (60, 3000), (60, -1500)):
        user32.SetWindowPos(window, None, x, y, 820, 610, 4)
        time.sleep(1)
        window = again(f"left at {x}, {y}")
        if not check(on_the_screen(window), f"it opens on the screen: {rect(window)}"):
            picture(f"left-at-{x}-{y}")
    user32.SetWindowPos(window, None, 10, 10, 1000, 700, 4)
    time.sleep(1)
    close()


def killed():
    say("== ended by force, then started")
    process = start(image(7))
    shows(7, "started", 30)
    time.sleep(2)
    subprocess.run(["taskkill", "/f", "/im", "NoirView.exe"], capture_output=True)
    process.wait()
    until(lambda: not running(), 10)
    before = notes()
    start(image(8))
    shows(8, "started again", 30)
    time.sleep(1)
    check(notes() == before, f"graphics as before: {notes() or 'OpenGL'}")
    close()


def main():
    shutil.rmtree(WORK, ignore_errors=True)
    os.makedirs(IMAGES)
    os.makedirs(APP)
    for name in os.listdir(SOURCE):
        path = os.path.join(SOURCE, name)
        if os.path.isfile(path):
            shutil.copy(path, APP)
    open(os.path.join(APP, "portable.marker"), "w").close()
    # The pointer hidden in fullscreen, say, comes back as it moves.
    user32.SetCursorPos(5, 5)
    for n in range(12):
        make(image(n), n)
    say(f"screen {user32.GetSystemMetrics(0)} x {user32.GetSystemMetrics(1)}")
    try:
        if ONLY:
            larger_screen()
            start(image(6))
            shows(6, "started", 60)
            time.sleep(2)
            close()
            parts = [(name, int(times or 1)) for name, _, times in (part.partition("*") for part in ONLY.split(","))]
        else:
            parts = [(part.__name__, 1) for part in (
                second_start, with_the_mouse, opened_by_the_dialog, moving, deleting, copying, dropped, place, long_use,
                closed_while_starting, many_at_once, many_at_the_very_first, killed, other_graphics)]
            parts = parts if first_start() else []
            larger_screen()
        for name, times in parts:
            for _ in range(times):
                globals()[name]()
                # What one part leaves does not spoil the next.
                if running():
                    check(False, f"{name}: the program is still there")
                    subprocess.run(["taskkill", "/f", "/im", "NoirView.exe"], capture_output=True)
                    until(lambda: not running(), 10)
    except Exception as e:  # Told with the rest, and the program closed.
        import traceback
        traceback.print_exc()
        problems.append(repr(e))
    subprocess.run(["taskkill", "/f", "/im", "NoirView.exe"], capture_output=True)
    trace = "\n".join(traces()).splitlines()
    for line in [l for l in trace if l and l != "noirview frame"][:90]:
        print("trace:", line[:300])
    print(f"{len(problems)} wrong")
    for text in problems:
        print("WRONG", text)
    sys.exit(bool(problems))


main()
