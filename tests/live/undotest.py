"""Undo, open it again, redo, do it again: several requests in one bj process (" ;; " between
them), on our own Tk test windows only (BJ_TEST_ONLY_PIDS). No AI (no key). Reopening an app is
not really done (BJ_TEST_NO_LAUNCH): the trace must show which app would have been opened.
usage: python tests/live/undotest.py [ROUNDS]"""
import os, sys, subprocess, time, tempfile, shutil, json, glob, ctypes
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 else 1
APP = "BjTestApp"
A, B, C = f"A - {APP}", f"B - {APP}", f"C - {APP}"
u32 = ctypes.windll.user32

def state(title):
    h = u32.FindWindowW(None, title)
    if not h: return "gone"
    return "min" if u32.IsIconic(h) else "max" if u32.IsZoomed(h) else "normal"

def run_case(name, cmds, want):
    d = tempfile.mkdtemp(prefix="bjut_", dir=WORK)
    log = os.path.join(d, "log.txt"); c1 = os.path.join(d, "c1.txt")
    p1 = subprocess.Popen([sys.executable, os.path.join(HERE, "testwins.py"), APP, log, c1, "A", "B", "C"])
    def lines():
        return open(log, encoding="utf-8").read().splitlines() if os.path.exists(log) else []
    t0 = time.time()
    while not any(l.startswith("ready") for l in lines()) and time.time() - t0 < 10: time.sleep(0.1)
    time.sleep(0.6)
    for t in (A, B, C):
        n = len(lines())
        with open(c1, "a", encoding="utf-8") as fh: fh.write(f"front {t}\n")
        t1 = time.time()
        while len(lines()) == n and time.time() - t1 < 3: time.sleep(0.05)
        time.sleep(0.25)
    env = dict(os.environ)
    env.update({"BJ_TEST_ONLY_PIDS": str(p1.pid), "BJ_TEST_NO_LAUNCH": "1", "ANTHROPIC_API_KEY": "", "BJ_API_KEY": "",
                "LOCALAPPDATA": os.path.join(d, "local"), "APPDATA": os.path.join(d, "roaming"),
                "BJ_TRACE_DIR": os.path.join(d, "traces"), "BJ_AUDIT_DIR": d})
    r = subprocess.run([BJ, "--app", " ;; ".join(cmds)], input="", capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, timeout=90)
    time.sleep(0.8)
    got = lines()
    res = {
        "closed": {l[7:] for l in got if l.startswith("closed ")},
        "ctrlz": {l[6:] for l in got if l.startswith("ctrlz ")},
        "ctrly": {l[6:] for l in got if l.startswith("ctrly ")},
        "launched": [],
        "state": {t: state(t) for t in (A, B, C)},
    }
    for f in glob.glob(os.path.join(d, "traces", "*.jsonl")):
        for l in open(f, encoding="utf-8"):
            v = json.loads(l)
            if v.get("ev") == "launch_skipped": res["launched"].append(v["app"].lower())
    with open(c1, "a") as fh: fh.write("quit\n")
    try: p1.wait(5)
    except Exception: p1.kill()
    bad = [f"{k}={res[k]!r} want {v!r}" for k, v in want.items() if (res[k] if k != "state" else {t: res["state"][t] for t in v}) != v]
    ok = not bad
    steps = [l for l in r.stderr.splitlines() if l.startswith("[")]
    print(f"{'PASS' if ok else 'FAIL'}  {name:<44} " + ("" if ok else " | ".join(bad) + "\n      " + "\n      ".join(steps[-6:]) + "\n      " + (r.stderr.strip().splitlines() or [""])[-1]))
    if ok: shutil.rmtree(d, ignore_errors=True)
    return ok

PY = os.path.splitext(os.path.basename(sys.executable))[0].lower()
CASES = [
    ("close it, open it again", ["close it", "open it again"], {"closed": {C}, "launched": [PY]}),
    ("minimize it, bring it back", ["minimize it", "bring it back"], {"state": {C: "normal"}}),
    ("maximize it, undo", ["maximize it", "undo"], {"state": {C: "normal"}}),
    ("minimize it, undo, redo", ["minimize it", "undo", "redo"], {"state": {C: "min"}}),
    ("close it, do it again", ["close it", "do it again"], {"closed": {C, B}}),
    ("close it twice, undo the last two things", ["close it", "close it", "undo the last two things"], {"closed": {C, B}, "launched": [PY, PY]}),
    ("minimize, close, open it again x2", ["minimize it", "close it", "open it again", "open it again"], {"closed": {B}, "launched": [PY], "state": {C: "normal"}}),
    ("undo with nothing done: the app's ctrl+z", ["undo"], {"ctrlz": {C}}),
    ("redo with nothing undone: the app's ctrl+y", ["redo"], {"ctrly": {C}}),
    ("open it again with nothing closed (no AI)", ["open it again"], {"closed": set(), "launched": []}),
]
fails = 0
for rnd in range(ROUNDS):
    print(f"--- round {rnd+1}")
    for c in CASES:
        if not run_case(*c): fails += 1
print(f"=== {len(CASES)*ROUNDS - fails}/{len(CASES)*ROUNDS} passed")
sys.exit(1 if fails else 0)
