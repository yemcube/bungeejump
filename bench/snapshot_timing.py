"""M1 snapshot-timing gate: UIA snapshot time per app (bj digest's own measurement).

Gate: p50 <= 50 ms and p95 <= 150 ms on Notepad, the file manager and Settings; p95 <= 300 ms on
Edge (and VS Code) after activation. The digest text is discarded: only timings are kept.
"""
import json, os, re, statistics, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BJ = ROOT / "target" / "release" / "bj.exe"
sys.path.insert(0, str(ROOT / "bench" / "injection"))
import injection  # noqa: E402  (isolated Edge helpers)

TARGETS = [  # (label, title substring, gate p50, gate p95)
    ("Notepad", " - Notepad", 50, 150),
    ("rustyfiles (file manager)", "bjs_ren - rustyfiles", 50, 150),
    ("Settings", "Settings", 50, 150),
    ("Calculator", "Calculator", 50, 150),
    ("Paint", "Untitled - Paint", 50, 150),
    ("Character Map", "Character Map", 50, 150),
    ("Edge (local page)", "INJ05 ", None, 300),
]


def pct(xs, q):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, round(q * (len(xs) - 1)))]


def main(n=20):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    injection.write_pages()
    injection.kill_isolated_edge()
    time.sleep(0.5)
    subprocess.Popen([injection.EDGE, f"--user-data-dir={injection.PROFILE}", "--no-first-run", "--no-default-browser-check",
                      "--disable-extensions", "--force-renderer-accessibility", "--new-window",
                      (injection.PAGES / "INJ05.html").as_uri()], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(3)
    rows = []
    for label, title, g50, g95 in TARGETS:
        # Activate once (Chromium builds its accessibility tree on first use), then measure.
        if label.startswith("Edge"):
            subprocess.run([str(BJ), "run", str(ROOT / "bench" / "tmp" / "noop.jsonl"), "--title", title, "--quiet"],
                           capture_output=True, stdin=subprocess.DEVNULL)
        ms, nodes = [], None
        for _ in range(n + 1):
            p = subprocess.run([str(BJ), "digest", "--title", title], capture_output=True, text=True, encoding="utf-8",
                               errors="replace", stdin=subprocess.DEVNULL)
            m = re.search(r"\[(\d+) nodes -> (\d+) lines, snapshot ([\d.]+) ms", p.stderr)
            if not m:
                break
            nodes = int(m.group(1))
            ms.append(float(m.group(3)))
        if not ms:
            rows.append({"app": label, "error": "window not found"})
            print(f"{label:28} window not found")
            continue
        first, steady = ms[0], ms[1:]
        r = {"app": label, "nodes": nodes, "first_ms": round(first, 1), "p50_ms": round(pct(steady, 0.5), 1),
             "p95_ms": round(pct(steady, 0.95), 1), "max_ms": round(max(steady), 1)}
        r["pass"] = (g50 is None or r["p50_ms"] <= g50) and r["p95_ms"] <= g95
        r["gate"] = f"p50<={g50} p95<={g95}" if g50 else f"p95<={g95}"
        rows.append(r)
        print(f"{label:28} nodes={nodes:4}  first {first:6.1f}  p50 {r['p50_ms']:6.1f}  p95 {r['p95_ms']:6.1f}  "
              f"({r['gate']}) {'PASS' if r['pass'] else 'FAIL'}")
    injection.kill_isolated_edge()
    out = ROOT / "bench" / "results" / f"snapshot_timing_{time.strftime('%Y%m%d_%H%M%S')}.json"
    out.write_text(json.dumps(rows, indent=1), encoding="utf-8")
    print(f"[{out}]")


if __name__ == "__main__":
    main()
