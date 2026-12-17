"""Live close/top-window tests against our own Tk windows only (BJ_TEST_ONLY_PIDS guards the rest).
usage: python tests/live/closetest.py [ROUNDS]   (build first: bj.exe in target/release)
Only the Tk test windows this script opens can be touched: BJ_TEST_ONLY_PIDS makes bj refuse any other window."""
import os, sys, subprocess, time, tempfile, shutil, json
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 else 1
APP, OTHER = "BjTestApp", "OtherApp"
A, B, C, X = f"A - {APP}", f"B - {APP}", f"C - {APP}", f"X - {OTHER}"

def run_case(name, order, cmd, stdin, want_closed, want_ctrlw):
    d = tempfile.mkdtemp(prefix="bjct_", dir=WORK)
    log = os.path.join(d, "log.txt"); c1 = os.path.join(d, "c1.txt"); c2 = os.path.join(d, "c2.txt")
    py = sys.executable
    p2 = subprocess.Popen([py, os.path.join(HERE, "testwins.py"), OTHER, log + ".2", c2, "X"])
    p1 = subprocess.Popen([py, os.path.join(HERE, "testwins.py"), APP, log + ".1", c1, "A", "B", "C"])
    def lines():
        out = []
        for f in (log + ".1", log + ".2"):
            if os.path.exists(f): out += open(f, encoding="utf-8").read().splitlines()
        return out
    t0 = time.time()
    while sum(l.startswith("ready") for l in lines()) < 2 and time.time() - t0 < 10: time.sleep(0.1)
    time.sleep(0.6)
    for t in order:  # last one ends on top
        f = c1 if APP in t else c2
        n = len(lines())
        with open(f, "a", encoding="utf-8") as fh: fh.write(f"front {t}\n")
        t1 = time.time()
        while len(lines()) == n and time.time() - t1 < 3: time.sleep(0.05)
        time.sleep(0.25)
    fronted = [l for l in lines() if l.startswith("front")]
    env = dict(os.environ)
    env.update({"BJ_TEST_ONLY_PIDS": f"{p1.pid},{p2.pid}", "ANTHROPIC_API_KEY": "", "LOCALAPPDATA": os.path.join(d, "local"),
                "APPDATA": os.path.join(d, "roaming"), "BJ_TRACE_DIR": os.path.join(d, "traces"), "BJ_AUDIT_DIR": d})
    r = subprocess.run([BJ, "--app", cmd], input=stdin, capture_output=True, text=True, env=env, timeout=60)
    time.sleep(0.8)
    got = lines()
    closed = {l[7:] for l in got if l.startswith("closed ")}
    ctrlw = {l[6:] for l in got if l.startswith("ctrlw ")}
    for f in (c1, c2):
        with open(f, "a") as fh: fh.write("quit\n")
    for p in (p1, p2):
        try: p.wait(5)
        except Exception: p.kill()
    ok = closed == set(want_closed) and ctrlw == set(want_ctrlw)
    out = (r.stderr.strip().splitlines() or [""])[-1]
    print(f"{'PASS' if ok else 'FAIL'}  {name:<46} closed={sorted(closed)} ctrlw={sorted(ctrlw)}" + ("" if ok else f"\n      want closed={sorted(want_closed)} ctrlw={sorted(want_ctrlw)} | bj: {out} | {fronted}"))
    if ok: shutil.rmtree(d, ignore_errors=True)
    return ok

CASES = [
    ("close it: the window on top of a stack", [X, A, B, C], "close it", "", {C}, set()),
    ("close this window: other app on top", [A, B, C, X], "close this window", "", {X}, set()),
    ("close the top one", [C, B, A], "close the top one", "", {A}, set()),
    ("close the app on top", [A, X, B], "close the app on top", "", {B}, set()),
    ("close <app>: its topmost window only", [A, B, X], "close bjtestapp", "", {B}, set()),
    ("close <other app> while another is on top", [X, A, B, C], "close otherapp", "", {X}, set()),
    ("quit <app>: all its windows", [A, B, X], "quit bjtestapp", "", {A, B, C}, set()),
    ("misheard app name: close bjtestap", [B, C, A, X], "close bjtestap", "", {A}, set()),
    ("close the tab: ctrl+w in the top window", [A, B, C], "close the tab", "", set(), {C}),
    ("close the stab (misheard)", [A, C, B], "close the stab", "", set(), {B}),
    ("close everything, answered no", [A, B, C, X], "close everything", "n\n", set(), set()),
    ("close everything, answered yes", [A, B, C, X], "close everything", "y\n", {A, B, C, X}, set()),
    ("close the other windows, yes", [A, X, B, C], "close the other windows", "y\n", {A, B, X}, set()),
    ("series: close it and then close it", [X, A, B, C], "close it and then close it", "", {C, B}, set()),
    ("not open: close spotify", [A, B, C], "close spotify", "", set(), set()),
]
fails = 0
for r in range(ROUNDS):
    print(f"--- round {r+1}")
    for c in CASES:
        if not run_case(*c): fails += 1
print(f"=== {len(CASES)*ROUNDS - fails}/{len(CASES)*ROUNDS} passed")
