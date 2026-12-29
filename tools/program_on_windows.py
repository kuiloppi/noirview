"""The program itself on Windows: opened, used with keys and closed as a person
would, and looked at from the outside (the picture on the screen, the window,
the files). Tells what differs from what is expected; exit code 1 if anything.

Usage: python program_on_windows.py FOLDER_OF_THE_PROGRAM EMPTY_WORK_FOLDER

--pictures also prints small pictures of the screen, as base64 JPEG.
Needs Pillow. The keys go to the window in front: leave the computer alone.
"""
import base64
import colorsys
import ctypes
import io
import json
import os
import shutil
import subprocess
import sys
import time
from ctypes import wintypes

from PIL import Image, ImageDraw, ImageGrab

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.QueryFullProcessImageNameW.argtypes = [
    wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
for name in ("GetWindowRect", "GetClientRect", "ClientToScreen"):
    getattr(user32, name).argtypes = [wintypes.HWND, ctypes.c_void_p]
for name in ("IsWindowVisible", "IsIconic", "IsZoomed", "SetForegroundWindow", "BringWindowToTop"):
    getattr(user32, name).argtypes = [wintypes.HWND]
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND] + [ctypes.c_int] * 4 + [wintypes.UINT]
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.keybd_event.argtypes = [wintypes.BYTE, wintypes.BYTE, wintypes.DWORD, ctypes.c_size_t]
Found = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

PICTURES = "--pictures" in sys.argv
ARGS = [a for a in sys.argv[1:] if not a.startswith("--")]
SOURCE, WORK = map(os.path.abspath, ARGS[:2])
APP = os.path.join(WORK, "app")
EXE = os.path.join(APP, "NoirView.exe")
DATA = os.path.join(APP, "data")
IMAGES = os.path.join(WORK, "images")
KEYS = {"left": 0x25, "right": 0x27, "escape": 0x1B, "delete": 0x2E, "enter": 0x0D, "f11": 0x7A,
        "tab": 0x09, "g": 0x47, "s": 0x53, "i": 0x49, "t": 0x54}
problems = []
started = time.time()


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


def key(window, name, times=1):
    user32.BringWindowToTop(window)
    user32.SetForegroundWindow(window)
    time.sleep(0.05)
    for _ in range(times):
        user32.keybd_event(KEYS[name], user32.MapVirtualKeyW(KEYS[name], 0), 0, 0)
        time.sleep(0.03)
        user32.keybd_event(KEYS[name], user32.MapVirtualKeyW(KEYS[name], 0), 2, 0)
        time.sleep(0.03)


def image(n):
    return os.path.join(IMAGES, f"p{n:02}.png")


def make(path, n):
    made = Image.new("RGB", (1600, 1000), colour(n))
    ImageDraw.Draw(made).rectangle((40, 40, 300, 200), fill="white")
    made.save(path)


def start(*args):
    env = dict(os.environ, NOIRVIEW_WATCH_CONTROL=os.path.join(WORK, "watch"), NOIRVIEW_FRAME_TRACE="1")
    log = open(os.path.join(WORK, "trace.txt"), "ab")
    return subprocess.Popen([EXE, *args], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)


def shows(n, what, seconds=15.0, window=None):
    right, took = until(lambda: any(shown(w) == n for w, _, _ in windows() if window in (None, w)), seconds)
    check(right, f"{what}: image {n} is shown ({took:.1f} s)" if right else
          f"{what}: image {n} is not shown, but {[(t, shown(w)) for w, _, t in windows()]}")
    return right


def close(expected=0):
    left = windows()
    for window, _, _ in left:
        user32.PostMessageW(window, 0x10, 0, 0)
    gone, took = until(lambda: not windows(), 20)
    check(gone, f"{len(left)} window(s) closed in {took:.1f} s")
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
    return [n for n in names if n.startswith(("backend", "opengl"))]


def cpu_time(pid):
    process = kernel32.OpenProcess(0x1000, False, pid)
    times = [wintypes.FILETIME() for _ in range(4)]
    kernel32.GetProcessTimes(process, *map(ctypes.byref, times))
    kernel32.CloseHandle(process)
    return sum(t.dwHighDateTime << 32 | t.dwLowDateTime for t in times[2:]) / 1e7


def fresh():
    shutil.rmtree(DATA, ignore_errors=True)


def first_start():
    say("== the first start, with an image")
    start(image(3))
    if not shows(3, "started with an image", 60):
        picture("first-start")
        return False
    time.sleep(1.5)
    found = windows()
    check(len(found) == 1, f"one window: {found}")
    window, pid, _ = found[0]
    say(f"      graphics: {graphics()}; {notes()}")
    picture("first-start", window)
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


def many_at_once(count=4):
    say(f"== {count} images opened at the same time")
    before = notes()
    for n in range(count):
        start(image(n))
    there, took = until(lambda: len(windows()) == count, 60)
    check(there, f"{len(windows())} windows of {count} ({took:.1f} s)")
    time.sleep(6)
    # Each to the front in turn.
    images = set()
    for window, _, _ in windows():
        user32.SetWindowPos(window, wintypes.HWND(-1), 0, 0, 0, 0, 3)
        time.sleep(0.7)
        images.add(shown(window))
        user32.SetWindowPos(window, wintypes.HWND(-2), 0, 0, 0, 0, 3)
    check(images == set(range(count)), f"each its own image: {images}")
    picture("many")
    check(notes() == before, f"graphics as before: {notes() or 'OpenGL'}, before {before or 'OpenGL'}")
    close()


def graphics():
    """The graphics that the last start ended up with, in its own words."""
    text = open(os.path.join(WORK, "trace.txt"), errors="replace").read()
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
    for n in range(12):
        make(image(n), n)
    say(f"screen {user32.GetSystemMetrics(0)} x {user32.GetSystemMetrics(1)}")
    try:
        if first_start():
            second_start()
            closed_while_starting()
            many_at_once()
            killed()
            other_graphics()
    except Exception as e:  # Told with the rest, and the program closed.
        import traceback
        traceback.print_exc()
        problems.append(repr(e))
    subprocess.run(["taskkill", "/f", "/im", "NoirView.exe"], capture_output=True)
    trace = open(os.path.join(WORK, "trace.txt"), errors="replace").read().splitlines()
    for line in [l for l in trace if l != "noirview frame"][:60]:
        print("trace:", line[:300])
    print(f"{len(problems)} wrong")
    for text in problems:
        print("WRONG", text)
    sys.exit(bool(problems))


main()
