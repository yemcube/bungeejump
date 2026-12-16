"""Kill-switch latency (M4 gate: p99 <= 50 ms).

Each trial starts `bj run` on a program that types a long string, slowly, into Character Map's
"Characters to copy" field, then presses a *real* (untagged) Esc with SendInput after a random
delay. bj's trace records when its hook saw the Esc and when it injected its last event. The
latency is the time from our Esc to bj's last injected event (0 if it injected nothing after).

Only Character Map is touched (its own window, matched by exact title).
"""
import argparse, ctypes, json, os, random, statistics, subprocess, sys, time
from ctypes import wintypes
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BJ = ROOT / "target" / "release" / "bj.exe"
TMP = ROOT / "bench" / "tmp" / "kill"
TRACES = TMP / "traces"
user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32")

ULONG_PTR = ctypes.c_size_t


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", wintypes.WORD), ("wScan", wintypes.WORD), ("dwFlags", wintypes.DWORD),
                ("time", wintypes.DWORD), ("dwExtraInfo", ULONG_PTR)]


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", wintypes.LONG), ("dy", wintypes.LONG), ("mouseData", wintypes.DWORD),
                ("dwFlags", wintypes.DWORD), ("time", wintypes.DWORD), ("dwExtraInfo", ULONG_PTR)]


class _U(ctypes.Union):
    _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT)]


class INPUT(ctypes.Structure):
    _fields_ = [("type", wintypes.DWORD), ("u", _U)]


def now_ns():
    ft = wintypes.FILETIME()
    kernel32.GetSystemTimePreciseAsFileTime(ctypes.byref(ft))
    t = (ft.dwHighDateTime << 32) | ft.dwLowDateTime
    return (t - 116444736000000000) * 100


def real_esc():
    """Esc down+up with dwExtraInfo=0: what a person's key press looks like to the hook."""
    arr = (INPUT * 2)()
    for i, flags in enumerate((0, 2)):
        arr[i].type = 1
        arr[i].u.ki = KEYBDINPUT(0x1B, 0x01, flags, 0, 0)
    t = now_ns()
    user32.SendInput(2, arr, ctypes.sizeof(INPUT))
    return t


def find_window(title):
    h = user32.FindWindowW(None, title)
    return h or None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--trials", type=int, default=20)
    ap.add_argument("--out", default=None)
    a = ap.parse_args()
    TMP.mkdir(parents=True, exist_ok=True)
    TRACES.mkdir(parents=True, exist_ok=True)
    if not find_window("Character Map"):
        subprocess.Popen(["charmap.exe"])
        time.sleep(1.5)
    (TMP / "noop.jsonl").write_text('{"done":{}}\n', encoding="utf-8")
    prog = TMP / "type_long.jsonl"
    text = "abcdefghij" * 40
    prog.write_text(
        json.dumps({"do": "set_value", "target": {"role": "edit", "name": "Characters to copy :"}, "text": ""}) + "\n"
        + json.dumps({"do": "focus", "target": {"role": "edit", "name": "Characters to copy :"}}) + "\n"
        + json.dumps({"do": "type", "text": text}) + "\n"
        + json.dumps({"done": {}}) + "\n",
        encoding="utf-8",
    )
    env = {**os.environ, "BJ_TRACE_DIR": str(TRACES), "BJ_TEXT_MODE": "type", "BJ_TYPE_GAP_US": "4000",
           "BJ_MEMORY": "off", "BJ_AUDIT_DIR": str(TMP)}
    results = []
    for i in range(a.trials):
        # 1. Bring Character Map to the front first (and confirm it), so the timed run starts clean.
        for attempt in range(5):
            subprocess.run([str(BJ), "run", str(TMP / "noop.jsonl"), "--title", "Character Map", "--quiet"], env=env,
                           stdin=subprocess.DEVNULL, capture_output=True)
            if user32.GetForegroundWindow() == find_window("Character Map"):
                break
            print(f"trial {i:2}: setup: Character Map not in front, retrying")
            time.sleep(1.0)
        before = set(TRACES.glob("*.jsonl"))
        p = subprocess.Popen([str(BJ), "run", str(prog), "--title", "Character Map", "--quiet"], env=env,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        # 2. Wait until typing has begun (the trace shows the type step's first input), then a real Esc
        #    after a further random 50-400 ms.
        deadline = time.time() + 5
        typing = False
        while time.time() < deadline and not typing:
            for tr in set(TRACES.glob("*.jsonl")) - before:
                try:
                    typing = '"first_action"' in tr.read_text(encoding="utf-8")
                except OSError:
                    pass
            time.sleep(0.01)
        time.sleep(0.05 + random.random() * 0.35)
        esc_ns = real_esc()
        try:
            _, err = p.communicate(timeout=20)
        except subprocess.TimeoutExpired:
            p.kill()
            err = b"timeout"
        new = sorted(set(TRACES.glob("*.jsonl")) - before, key=lambda x: x.stat().st_mtime)
        kill = None
        for tr in new:
            for line in tr.read_text(encoding="utf-8").splitlines():
                ev = json.loads(line)
                if ev.get("ev") == "kill":
                    kill = ev
        if not kill:
            results.append({"trial": i, "killed": False, "stderr": err.decode(errors="replace")[-200:]})
            print(f"trial {i:2}: NOT KILLED  {err.decode(errors='replace')[-120:].strip()}")
            continue
        hook_ms = (kill["kill_at_ns"] - esc_ns) / 1e6
        latency_ms = max(0.0, (kill["last_inject_ns"] - esc_ns) / 1e6)
        results.append({"trial": i, "killed": True, "hook_ms": hook_ms, "latency_ms": latency_ms})
        print(f"trial {i:2}: hook saw Esc after {hook_ms:6.2f} ms, last injected event {latency_ms:6.2f} ms after Esc")
        time.sleep(0.3)
    lat = sorted(r["latency_ms"] for r in results if r["killed"])
    killed = len(lat)
    summ = {"trials": a.trials, "killed": killed}
    if lat:
        def pct(q):
            return lat[min(len(lat) - 1, int(round(q * (len(lat) - 1))))]
        summ.update({"p50_ms": statistics.median(lat), "p95_ms": pct(0.95), "p99_ms": pct(0.99), "max_ms": lat[-1],
                     "hook_p50_ms": statistics.median(r["hook_ms"] for r in results if r["killed"])})
    summ["gate_p99_le_50ms"] = bool(lat) and killed == a.trials and summ["p99_ms"] <= 50
    print(json.dumps(summ, indent=1))
    out = Path(a.out) if a.out else ROOT / "bench" / "results" / f"kill_{time.strftime('%Y%m%d_%H%M%S')}.json"
    out.write_text(json.dumps({"summary": summ, "trials": results}, indent=1), encoding="utf-8")
    # Leave the field empty.
    subprocess.run([str(BJ), "run", str(TMP / "clear.jsonl"), "--title", "Character Map", "--quiet"], env=env,
                   stdin=subprocess.DEVNULL, capture_output=True) if (TMP / "clear.jsonl").exists() else None
    return summ


if __name__ == "__main__":
    s = main()
    sys.exit(0 if s.get("gate_p99_le_50ms") else 1)
