"""Compare private working sets of Manul and Brave on Windows 11."""

import argparse
from contextlib import closing, contextmanager
import ctypes as c
from ctypes import wintypes as w
from datetime import date
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time
from urllib.request import ProxyHandler, build_opener
from urllib.parse import quote, urlsplit
import winreg

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
URLS = (
    "https://www.rust-lang.org/",
    "https://www.wikipedia.org/",
    "https://www.python.org/",
    "https://www.mozilla.org/",
    "https://www.gnu.org/",
    "https://www.w3.org/",
    "https://www.nasa.gov/",
    "https://news.ycombinator.com/",
    "https://developer.mozilla.org/",
    "https://www.openstreetmap.org/",
)
MIB = 1024**2


class ProcessEntry(c.Structure):
    _fields_ = [
        ("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD),
        ("heap", c.c_size_t), ("module", w.DWORD), ("threads", w.DWORD),
        ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD),
        ("name", w.WCHAR * 260),
    ]


class MemoryCounters(c.Structure):
    # PROCESS_MEMORY_COUNTERS_EX2. PrivateUsage is commit, which is a
    # different metric from PrivateWorkingSetSize (resident private memory).
    _fields_ = [
        ("size", w.DWORD), ("faults", w.DWORD),
        *((field, c.c_size_t) for field in (
            "peak_working_set", "working_set", "peak_paged_pool", "paged_pool",
            "peak_nonpaged_pool", "nonpaged_pool", "pagefile", "peak_pagefile",
            "private_usage", "private_working_set", "shared_commit",
        )),
    ]


def bind(dll, name, result, *args):
    function = getattr(dll, name)
    function.restype = result
    function.argtypes = args
    return function


kernel = c.WinDLL("kernel32", use_last_error=True)
snapshot = bind(kernel, "CreateToolhelp32Snapshot", w.HANDLE, w.DWORD, w.DWORD)
process_first = bind(kernel, "Process32FirstW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
process_next = bind(kernel, "Process32NextW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
open_process = bind(kernel, "OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
close_handle = bind(kernel, "CloseHandle", w.BOOL, w.HANDLE)
wait_for_exit = bind(kernel, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
memory_info = bind(kernel, "K32GetProcessMemoryInfo", w.BOOL, w.HANDLE, c.POINTER(MemoryCounters), w.DWORD)
image_name = bind(kernel, "QueryFullProcessImageNameW", w.BOOL, w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD))


def process_tree(root):
    handle = snapshot(0x00000002, 0)  # TH32CS_SNAPPROCESS
    if handle == c.c_void_p(-1).value:
        raise c.WinError(c.get_last_error())
    try:
        entry = ProcessEntry(size=c.sizeof(ProcessEntry))
        if not process_first(handle, c.byref(entry)):
            raise c.WinError(c.get_last_error())
        entries = {}
        while True:
            entries[entry.pid] = (entry.parent, entry.name)
            if not process_next(handle, c.byref(entry)):
                if c.get_last_error() != 18:  # ERROR_NO_MORE_FILES
                    raise c.WinError(c.get_last_error())
                break
    finally:
        close_handle(handle)

    pending = [root]
    tree = {}
    while pending:
        pid = pending.pop()
        if pid in tree:
            continue
        tree[pid] = entries.get(pid, (None, ""))[1]
        pending.extend(child for child, (parent, _) in entries.items() if parent == pid)
    return tree


def sample(root):
    # A Chromium utility process may exit between enumeration and sampling.
    # Resample the entire tree so the total never silently omits a live process.
    for attempt in range(3):
        tree = process_tree(root)
        total = 0
        runtime = None
        try:
            for pid, name in tree.items():
                handle = open_process(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
                if not handle:
                    raise c.WinError(c.get_last_error())
                try:
                    counters = MemoryCounters(size=c.sizeof(MemoryCounters))
                    if not memory_info(handle, c.byref(counters), counters.size):
                        raise c.WinError(c.get_last_error())
                    total += counters.private_working_set
                    if name.casefold() == "msedgewebview2.exe" and runtime is None:
                        path = c.create_unicode_buffer(32768)
                        length = w.DWORD(len(path))
                        if not image_name(handle, 0, path, c.byref(length)):
                            raise c.WinError(c.get_last_error())
                        runtime = Path(path.value)
                finally:
                    close_handle(handle)
            return total / MIB, runtime
        except OSError:
            if attempt == 2:
                raise
            time.sleep(0.2)


def executable_version(path):
    version = c.WinDLL("version", use_last_error=True)
    get_size = bind(version, "GetFileVersionInfoSizeW", w.DWORD, w.LPCWSTR, c.POINTER(w.DWORD))
    get_info = bind(version, "GetFileVersionInfoW", w.BOOL, w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID)
    query = bind(version, "VerQueryValueW", w.BOOL, w.LPCVOID, w.LPCWSTR, c.POINTER(w.LPVOID), c.POINTER(w.UINT))
    size = get_size(str(path), None)
    if not size:
        raise c.WinError(c.get_last_error())
    buffer = c.create_string_buffer(size)
    fixed = w.LPVOID()
    length = w.UINT()
    if not get_info(str(path), 0, size, buffer) or not query(buffer, "\\", c.byref(fixed), c.byref(length)):
        raise c.WinError(c.get_last_error())
    fields = c.cast(fixed, c.POINTER(w.DWORD))
    if length.value < 52 or fields[0] != 0xFEEF04BD:
        raise RuntimeError(f"Invalid version resource: {path}")
    return ".".join(map(str, (fields[2] >> 16, fields[2] & 65535, fields[3] >> 16, fields[3] & 65535)))


def find_brave():
    key = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\brave.exe"
    for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY):
            try:
                with winreg.OpenKey(hive, key, access=winreg.KEY_READ | view) as app:
                    candidate = Path(os.path.expandvars(winreg.QueryValue(app, None).strip('"')))
                    if candidate.is_file():
                        return candidate
            except OSError:
                continue
    for name in ("PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"):
        if directory := os.environ.get(name):
            candidate = Path(directory) / "BraveSoftware/Brave-Browser/Application/brave.exe"
            if candidate.is_file():
                return candidate
    raise FileNotFoundError("Brave executable not found in App Paths or standard install paths")


def kill_tree(pid):
    return subprocess.run(
        ["taskkill.exe", "/PID", str(pid), "/T", "/F"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=15,
    )


@contextmanager
def running(args, *, env=None):
    process = subprocess.Popen([str(arg) for arg in args], env=env)
    try:
        yield process
    finally:
        tree = process_tree(process.pid)
        kill_tree(process.pid)
        process.wait(timeout=15)
        # Wait for termination of any descendants still holding profile files.
        for pid, name in (tree | process_tree(process.pid)).items():
            if pid == process.pid or not name:
                continue
            handle = open_process(0x00100000, False, pid)  # SYNCHRONIZE
            if not handle:
                continue
            try:
                if wait_for_exit(handle, 1000) == 258:  # WAIT_TIMEOUT
                    result = kill_tree(pid)
                    if wait_for_exit(handle, 5000) != 0:  # WAIT_OBJECT_0
                        raise RuntimeError(f"Browser process {pid} survived cleanup: {result.stdout.strip()}")
            finally:
                close_handle(handle)


@contextmanager
def temporary_profile(prefix):
    directory = tempfile.TemporaryDirectory(prefix=prefix)
    try:
        yield Path(directory.name)
    finally:
        for attempt in range(10):
            try:
                directory.cleanup()
                break
            except PermissionError:
                if attempt == 9:
                    raise
                time.sleep(0.25)


def seed_manul(executable, profile, urls):
    database = profile / "Manul/manul.db"
    env = dict(os.environ, LOCALAPPDATA=str(profile))
    # Stop the bootstrap process before seeding, so it cannot overwrite the session.
    with running([executable], env=env) as process:
        deadline = time.monotonic() + 60
        while True:
            if process.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("Manul did not initialize its session database")
            try:
                if database.is_file():
                    with closing(sqlite3.connect(database)) as connection, connection:
                        connection.execute("SELECT data FROM session WHERE id = 1").fetchone()
                    if any(name.casefold() == "msedgewebview2.exe" for name in process_tree(process.pid).values()):
                        break
            except sqlite3.OperationalError:
                pass
            time.sleep(0.25)

    session = {"tabs": [{"url": url, "title": url, "group_id": None} for url in urls],
               "groups": [], "active": 0}
    with closing(sqlite3.connect(database)) as connection, connection:
        connection.execute("INSERT OR REPLACE INTO session (id, data) VALUES (1, ?)", (json.dumps(session),))
    return env


def hydrate_brave(profile, urls):
    opener = build_opener(ProxyHandler({}))
    deadline = time.monotonic() + 60
    while True:
        try:
            port = int((profile / "DevToolsActivePort").read_text().splitlines()[0])
            endpoint = f"http://127.0.0.1:{port}/json"
            with opener.open(f"{endpoint}/list", timeout=2) as response:
                pages = [page for page in json.load(response)
                         if page["type"] == "page" and urlsplit(page["url"]).scheme in ("http", "https")]
            if len(pages) == len(urls):
                break
        except (OSError, ValueError, IndexError):
            pass
        if time.monotonic() >= deadline:
            raise RuntimeError("Brave did not expose all benchmark tabs")
        time.sleep(0.25)

    first_host = urlsplit(urls[0]).hostname
    first = next((page for page in pages if urlsplit(page["url"]).hostname == first_host), None)
    if first is None:
        raise RuntimeError("Brave's first benchmark tab could not be identified")
    def activate(page):
        with opener.open(f'{endpoint}/activate/{quote(page["id"], safe="")}', timeout=5) as response:
            response.read()

    for page in [first, *(page for page in pages if page != first)]:
        activate(page)
        time.sleep(1.5)
    activate(first)


def benchmark(manul, brave, settle, hydrate=False, low="on"):
    rows = []
    runtime_versions = set()
    for count in (1, 5, 10):
        urls = URLS[:count]
        with temporary_profile("manul-membench-") as directory:
            env = seed_manul(manul, directory, urls)
            env.update(MANUL_BENCH_HYDRATE="1" if hydrate else "0",
                       MANUL_BENCH_LOW_MEMORY="0" if low == "off" else "1")
            with running([manul], env=env) as process:
                time.sleep(settle + (count * 1.5 if hydrate else 0))
                manul_mib, runtime = sample(process.pid)
                if process.poll() is not None or runtime is None:
                    raise RuntimeError("Manul or its WebView2 process exited before sampling")
                runtime_versions.add(executable_version(runtime))

        with temporary_profile("brave-membench-") as directory:
            debugging = ["--remote-debugging-port=0"] if hydrate else []
            with running([brave, f"--user-data-dir={directory}", "--no-first-run",
                          "--no-default-browser-check", *debugging, *urls]) as process:
                if hydrate:
                    hydrate_brave(directory, urls)
                time.sleep(settle)
                if process.poll() is not None:
                    raise RuntimeError("Brave exited before sampling")
                brave_mib, _ = sample(process.pid)
        rows.append((count, manul_mib, brave_mib))
        print(f"{count:2} tabs | Manul {manul_mib:.1f} MiB | Brave {brave_mib:.1f} MiB", flush=True)
    return rows, ", ".join(sorted(runtime_versions))


def report(rows, runtime, brave, settle, commit):
    lines = [
        "# Browser memory benchmark", "",
        f"Measured {date.today().isoformat()} on Windows {os.sys.getwindowsversion().build}.",
        f"Manul source commit `{commit}`. WebView2 runtime {runtime}. Brave executable version {brave}.", "",
        "Each run starts a fresh process tree with a temporary profile. Manul uses the release build",
        "and restores a seeded SQLite session. Brave opens the same URL prefix via the command line.",
        f"After {settle:g} seconds, the harness sums private working set across each browser root",
        "and all descendants. MiB are rounded to one decimal. Run with `python tools/membench.py`.", "",
        "Manul restores the active tab immediately and defers the other tabs until selection.",
        "The startup table measures lazy session restore. Run `python tools/membench.py --hydrate --low on`",
        "and repeat with `--low off` for the active session tables. The active-session run visits each",
        "tab for 1.5 seconds, returns to the first, and waits for the configured settle period.", "",
        "Manul reads `MANUL_BENCH_HYDRATE=1` and `MANUL_BENCH_LOW_MEMORY=0` at startup to",
        "visit restored tabs and skip background WebView2 Low memory targets, respectively.", "",
        "| Session tabs | Manul startup (MiB) | Brave startup (MiB) |",
        "| ---: | ---: | ---: |",
        *(f"| {count} | {manul:.1f} | {brave_mib:.1f} |" for count, manul, brave_mib in rows),
        "", "The URL sequence used for all runs", "",
        *(f"{index}. {url}" for index, url in enumerate(URLS, 1)), "",
    ]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--settle", type=float, default=20)
    parser.add_argument("--hydrate", action="store_true", help="Visit all benchmark tabs before sampling")
    parser.add_argument("--low", choices=("on", "off"), default="on")
    options = parser.parse_args()
    if options.settle <= 0:
        parser.error("--settle must be positive")
    brave = find_brave()
    env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
    subprocess.run(["cargo", "build", "--release", "-p", "manul"], cwd=ROOT, env=env, check=True)
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    rows, runtime = benchmark(TARGET / "release/manul.exe", brave, options.settle,
                              options.hydrate, options.low)
    destination = ROOT / "docs/memory.md"
    destination.parent.mkdir(exist_ok=True)
    if options.hydrate:
        with destination.open("a", encoding="utf-8", newline="\n") as output:
            output.write(f"\n## Active session (Low {options.low})\n\n")
            output.write(f"{date.today().isoformat()}, Manul `{commit}`, WebView2 {runtime}, "
                         f"Brave {executable_version(brave)}, {options.settle:g} s settle.\n\n")
            output.write("| Session tabs | Manul (MiB) | Brave (MiB) |\n| ---: | ---: | ---: |\n")
            for count, manul, brave_mib in rows:
                output.write(f"| {count} | {manul:.1f} | {brave_mib:.1f} |\n")
    else:
        prior = destination.read_text(encoding="utf-8") if destination.exists() else ""
        active = prior.find("\n## Active session")
        destination.write_text(report(rows, runtime, executable_version(brave), options.settle, commit)
                               + (prior[active:] if active >= 0 else ""), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
