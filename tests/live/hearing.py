"""Misheard words: a spoken request with a sound-alike word must still hit the button the user meant.
Runs the real planner (BJ_PLANNER_MODEL from D:/bungeejump/.env, a Haiku model) against our own
WinForms test windows only (BJ_TEST_ONLY_PIDS). No screenshots are sent (BJ_VISION=never).
usage: python hearing.py [ROUNDS]"""
import os, sys, subprocess, tempfile, time, shutil
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
ENV_DIR = os.environ.get("BJ_ENV_DIR", "D:/bungeejump")  # where .env (API key) lives
PROF = ("Who's using this? - ProfTest", ["Asha", "Ravi", "Guest", "Add profile"])
MAIL = ("Mail - DraftTest", ["Inbox", "Drafts", "New draft", "Settings"])
# (window, intent, spoken unsure words or None for typed, expected button)
CASES = [
    (PROF, "open fast profile", "fast", "Asha"),
    (PROF, "post profile", "post", "Asha"),
    (PROF, "open push profile", "push", "Asha"),
    (PROF, "open the second profile", "", "Ravi"),
    (PROF, "open guest profile", "", "Guest"),
    (MAIL, "click on new graph", "graph", "New draft"),
    (MAIL, "click sittings", "sittings", "Settings"),
    (MAIL, "click on drops", "drops", "Drafts"),
    (MAIL, "click inbox", "", "Inbox"),
]

def run(case, d):
    (title, labels), intent, unsure, want = case
    # Guard: only requests that go to the planner (which acts on the test window) are run; a
    # simple "open X" would launch an app or open a site on the real desktop.
    route = subprocess.run([BJ, "parse"] + intent.split(), capture_output=True, text=True, encoding="utf-8", errors="replace").stdout
    if not ("AI planner" in route or "-> Unknown" in route):
        return False, [], 0, f"SKIPPED: would not go to the planner ({route.strip()})"
    run.n = getattr(run, "n", 0) + 1
    log = os.path.join(d, f"btn{run.n}.log")
    w = subprocess.Popen(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "btnwin.ps1"), title, log, "|".join(labels)])
    t0 = time.time()
    def read():
        try: return open(log, encoding="utf-8-sig").read()
        except OSError: return ""
    while time.time() - t0 < 15 and "ready" not in read():
        time.sleep(0.1)
    time.sleep(0.4)
    env = {k: v for k, v in os.environ.items() if k not in ("ANTHROPIC_API_KEY",)}
    env.update({"BJ_TEST_ONLY_PIDS": str(w.pid), "BJ_VISION": "never", "LOCALAPPDATA": os.path.join(d, "local"), "APPDATA": os.path.join(d, "roaming"),
                "BJ_HOME": os.path.join(d, "home"), "BJ_TRACE_DIR": os.path.join(d, "traces"), "BJ_AUDIT_DIR": d})
    args = [BJ, "--app", "--title", title]
    if unsure is not None: args += ["--spoken", unsure]
    t1 = time.time()
    r = subprocess.run(args + [intent], input="", capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, cwd=ENV_DIR, timeout=90)
    ms = (time.time() - t1) * 1000
    time.sleep(0.5)
    w.kill(); w.wait()
    got = [l[8:] for l in read().splitlines() if l.startswith("pressed ")]
    last = (r.stderr.strip().splitlines() or ["?"])[-1]
    ok = got == [want] and last.startswith("DONE")
    return ok, got, ms, last

def main():
    rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 1
    d = tempfile.mkdtemp(prefix="bjhear_")
    for k in ("local", "roaming", "home", "traces"): os.makedirs(os.path.join(d, k), exist_ok=True)
    passed = total = 0
    for rnd in range(rounds):
        for c in CASES:
            if os.environ.get("BJ_ONLY") and os.environ["BJ_ONLY"] not in c[1]: continue
            ok, got, ms, last = run(c, d)
            total += 1; passed += ok
            sp = "typed" if c[2] is None else f"spoken unsure={c[2]!r}"
            print(f"{'PASS' if ok else 'FAIL'} r{rnd+1} {c[1]!r} ({sp}) -> pressed {got} want {c[3]!r} {ms:.0f} ms | {last[:120]}", flush=True)
    print(f"\n{passed}/{total} passed")
    if os.environ.get("BJ_KEEP"): print("kept", d)
    else: shutil.rmtree(d, ignore_errors=True)
    sys.exit(0 if passed == total else 1)

main()
