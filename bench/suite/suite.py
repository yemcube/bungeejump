"""M3 native task suite: 12 tasks on built-in Windows apps, each with setup, a machine check and cleanup.

Usage: python bench/suite/suite.py [--only id,id] [--reps N] [--warm]
--warm: use a fresh run memory (exact-match cache and app hints) for this session; default is cold (memory off).
Writes bench/results/suite_<timestamp>.json. Exit gate (M3): >= 85% success.
Runs `bj` with --yes: confirmations are auto-approved but counted from each trace.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BJ = str(ROOT / "target" / "release" / "bj.exe")
TMP = ROOT / "bench" / "tmp" / "suite"
TRACES = ROOT / "bench" / "results" / "traces"
ENV = {**os.environ, "BJ_TRACE_DIR": str(TRACES), "BJ_MEMORY": "off"}
if "--warm" in sys.argv:
    ENV.pop("BJ_MEMORY")
    ENV["BJ_MEMORY_DIR"] = str(ROOT / "bench" / "results" / f"memory_{time.strftime('%Y%m%d_%H%M%S')}")


def bj(*args: str, timeout: int = 90) -> tuple[int, str]:
    try:
        p = subprocess.run([BJ, *args], capture_output=True, text=True, encoding="utf-8", errors="replace",
                           timeout=timeout, stdin=subprocess.DEVNULL, env=ENV)
        return p.returncode, p.stdout + p.stderr
    except subprocess.TimeoutExpired as e:
        return 124, f"TIMEOUT {e}"


def digest(title: str) -> str | None:
    code, out = bj("digest", "--title", title, timeout=20)
    return out if code == 0 else None


def wait_digest(title: str, secs: float = 8) -> str | None:
    end = time.time() + secs
    while time.time() < end:
        d = digest(title)
        if d:
            return d
        time.sleep(0.4)
    return None


def start(target: str) -> None:
    subprocess.Popen(["cmd", "/c", "start", "", target], stdin=subprocess.DEVNULL,
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def program(title: str, lines: list[dict]) -> str:
    f = TMP / "_prog.jsonl"
    f.write_text("\n".join(json.dumps(l) for l in lines) + '\n{"done":{}}\n', encoding="utf-8")
    return bj("run", str(f), "--title", title, "--quiet", timeout=30)[1]


def ensure(title: str, launch: str) -> None:
    if not digest(title):
        start(launch)
        if not wait_digest(title):
            raise RuntimeError(f"could not open {title}")


def close_window(title: str) -> None:
    """Close a window we created, if present (ctrl+w for Notepad tabs and Explorer windows)."""
    for _ in range(3):
        if not digest(title):
            return
        program(title, [{"do": "key", "keys": "ctrl+w"}])
        time.sleep(0.4)


def read_file(p: Path) -> str | None:
    try:
        return p.read_text(encoding="utf-8-sig").replace("\r\n", "\n").strip()
    except OSError:
        return None


def calc_display() -> str:
    d = digest("Calculator") or ""
    m = re.search(r'"Display is ([^"]*)"', d)
    return m.group(1).strip() if m else ""


def calc_reset() -> None:
    ensure("Calculator", "calc.exe")
    program("Calculator", [{"do": "key", "keys": "esc"}])


def charmap_reset() -> None:
    ensure("Character Map", "charmap.exe")
    program("Character Map", [
        {"do": "set_value", "target": {"role": "edit", "name": "Characters to copy :"}, "text": ""},
        {"do": "select", "target": {"role": "combobox", "name": "Font :"}, "option": "Arial"},
        {"do": "toggle", "target": {"role": "checkbox", "name": "Advanced view"}, "state": False},
    ])


def charmap_value(name: str) -> str:
    d = digest("Character Map") or ""
    m = re.search(r'\[(?:edit|combobox)\] "' + re.escape(name) + r'" value="([^"]*)"', d)
    return m.group(1) if m else ""


def explorer_dir(name: str, files: dict[str, str] | None = None) -> Path:
    d = TMP / name
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir(parents=True)
    for fn, text in (files or {}).items():
        (d / fn).write_text(text, encoding="utf-8")
    start(str(d))
    if not wait_digest(name):
        raise RuntimeError(f"explorer window {name} did not open")
    time.sleep(0.5)
    return d


def paint_size() -> tuple[int, int] | None:
    d = digest("Paint") or ""
    m = re.search(r'"(\d+) × (\d+)px"', d)
    return (int(m.group(1)), int(m.group(2))) if m else None


T = str(TMP)

TASKS = [
    dict(id="notepad_save", start="Character Map", setup=lambda: ensure("Character Map", "charmap.exe"),
         intent=f"Open Notepad, type 'alpha beta' and save it as {T}\\t1.txt",
         check=lambda: read_file(TMP / "t1.txt") == "alpha beta",
         cleanup=lambda: close_window("t1.txt - Notepad")),
    dict(id="notepad_lines", start="Character Map", setup=lambda: ensure("Character Map", "charmap.exe"),
         intent=f"In a new Notepad document write three lines: one, two, three. Save it as {T}\\t2.txt",
         check=lambda: read_file(TMP / "t2.txt") == "one\ntwo\nthree",
         cleanup=lambda: close_window("t2.txt - Notepad")),
    dict(id="calc_multiply", start="Calculator", setup=calc_reset,
         intent="Use the calculator to compute 123 times 456",
         check=lambda: calc_display().replace(",", "") == "56088", cleanup=calc_reset),
    dict(id="calc_sqrt", start="Calculator", setup=calc_reset,
         intent="In the calculator, calculate the square root of 144",
         check=lambda: calc_display() == "12", cleanup=calc_reset),
    dict(id="calc_divide", start="Calculator", setup=calc_reset,
         intent="Calculate 1000 divided by 8",
         check=lambda: calc_display() == "125", cleanup=calc_reset),
    dict(id="charmap_euro", start="Character Map", setup=charmap_reset,
         intent="In Character Map, find the euro sign and put it in the Characters to copy box",
         check=lambda: "€" in charmap_value("Characters to copy :"), cleanup=charmap_reset),
    dict(id="charmap_font", start="Character Map", setup=charmap_reset,
         intent="Change the Character Map font to Courier New",
         check=lambda: charmap_value("Font :") == "Courier New", cleanup=charmap_reset),
    dict(id="files_newfolder", start="bjs_new", setup=lambda: explorer_dir("bjs_new"),
         intent="Create a new folder named reports here",
         check=lambda: (TMP / "bjs_new" / "reports").is_dir(), cleanup=lambda: close_window("bjs_new")),
    dict(id="files_rename", start="bjs_ren", setup=lambda: explorer_dir("bjs_ren", {"old.txt": "x"}),
         intent="Rename old.txt to renamed.txt",
         check=lambda: (TMP / "bjs_ren" / "renamed.txt").exists() and not (TMP / "bjs_ren" / "old.txt").exists(),
         cleanup=lambda: close_window("bjs_ren")),
    dict(id="files_open", start="bjs_open", setup=lambda: explorer_dir("bjs_open", {"notes.txt": "hello"}),
         intent="Open notes.txt",
         check=lambda: digest("notes.txt - Notepad") is not None,
         cleanup=lambda: (close_window("notes.txt - Notepad"), close_window("bjs_open"))),
    dict(id="paint_resize", start="Paint", setup=lambda: ensure("Paint", "mspaint.exe"),
         intent="In Paint, resize the image to 50 percent",
         check=None, cleanup=lambda: program("Paint", [{"do": "key", "keys": "ctrl+z"}])),
    dict(id="settings_bluetooth", start="Settings", setup=lambda: (start("ms-settings:about"), time.sleep(1.5)),
         intent="Open the Bluetooth & devices page in Settings",
         check=lambda: bool(re.search(r'\[(?:text|button)\] "Bluetooth & devices"', digest("Settings") or "")),
         cleanup=lambda: None),
]


def trace_stats(before: set[str]) -> dict:
    new = sorted(set(os.listdir(TRACES)) - before)
    st = {"calls": 0, "confirms": 0, "first_line_ms": [], "cache_hit": False, "first_action_ms": None, "route": "R3"}
    for f in new:
        for line in open(TRACES / f, encoding="utf-8"):
            r = json.loads(line)
            if r["ev"] == "plan_finished":
                st["calls"] += 1
                if r.get("first_line_ms"):
                    st["first_line_ms"].append(round(r["first_line_ms"]))
            elif r["ev"] == "confirm_asked":
                st["confirms"] += 1
            elif r["ev"] == "done" and r.get("cache_hit"):
                st["cache_hit"] = True
                st["route"] = "cache"
            elif r["ev"] == "done" and r.get("route"):
                st["route"] = r["route"]
            elif r["ev"] == "first_action" and st["first_action_ms"] is None:
                st["first_action_ms"] = round(r["since_submit_ms"])
    return st


def main() -> None:
    only = None
    reps = 1
    if "--only" in sys.argv:
        only = set(sys.argv[sys.argv.index("--only") + 1].split(","))
    if "--reps" in sys.argv:
        reps = int(sys.argv[sys.argv.index("--reps") + 1])
    TMP.mkdir(parents=True, exist_ok=True)
    TRACES.mkdir(parents=True, exist_ok=True)
    results = []
    for rep in range(reps):
        for t in TASKS:
            if only and t["id"] not in only:
                continue
            for f in TMP.glob("t*.txt"):
                f.unlink()
            err = ""
            try:
                t["setup"]()
            except Exception as e:  # setup failures are reported, not counted as agent failures
                print(f"{t['id']:<20} SETUP FAILED: {e}")
                results.append({"id": t["id"], "ok": None, "error": f"setup: {e}"})
                continue
            baseline = paint_size() if t["id"] == "paint_resize" else None
            before = set(os.listdir(TRACES))
            t0 = time.time()
            code, out = bj(t["intent"], "--title", t["start"], "--yes")
            secs = time.time() - t0
            time.sleep(0.3)
            if t["id"] == "paint_resize":
                now = paint_size()
                ok = bool(baseline and now and abs(now[0] * 2 - baseline[0]) <= 2 and abs(now[1] * 2 - baseline[1]) <= 2)
            else:
                # Apps finish some work after the UI settles (file renames, saves): poll briefly.
                end = time.time() + 3
                ok = bool(t["check"]())
                while not ok and time.time() < end:
                    time.sleep(0.3)
                    ok = bool(t["check"]())
            if not ok:
                err = "\n".join(out.strip().splitlines()[-6:])
                files = {f.name: repr(read_file(f)) for f in TMP.glob("t*.txt")}
                err += f"\nfiles: {files}"
            st = trace_stats(before)
            print(f"{t['id']:<20} {'PASS' if ok else 'FAIL'}  {secs:5.1f}s  calls={st['calls']} confirms={st['confirms']} first_line={st['first_line_ms']}{' CACHE' if st['cache_hit'] else ''}")
            if err:
                print("    " + err.replace("\n", "\n    "))
            results.append({"id": t["id"], "rep": rep, "ok": ok, "secs": round(secs, 2), "exit": code, **st, "tail": err})
            try:
                t["cleanup"]()
            except Exception as e:
                print(f"    cleanup failed: {e}")
    scored = [r for r in results if r["ok"] is not None]
    rate = sum(r["ok"] for r in scored) / max(1, len(scored))
    secs = sorted(r["secs"] for r in scored if r["ok"])
    summary = {"tasks": len(scored), "passed": sum(r["ok"] for r in scored), "success_rate": round(rate, 3),
               "median_secs_passed": secs[len(secs) // 2] if secs else None,
               "calls_per_task": round(sum(r["calls"] for r in scored) / max(1, len(scored)), 2),
               "confirms_per_task": round(sum(r["confirms"] for r in scored) / max(1, len(scored)), 2),
               "gate_85": rate >= 0.85, "mode": "warm" if "--warm" in sys.argv else "cold",
               "cache_hits": sum(1 for r in scored if r.get("cache_hit"))}
    print(json.dumps(summary, indent=2))
    out = Path(sys.argv[sys.argv.index("--out") + 1]) if "--out" in sys.argv else ROOT / "bench" / "results" / f"suite_{time.strftime('%Y%m%d_%H%M%S')}.json"
    out.write_text(json.dumps({"summary": summary, "results": results}, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
