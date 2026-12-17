"""Live tests for Stop and for speed, with a fake AI (tests/live/fakeai.py): no API calls, no cost.
Only our own Tk test windows can be touched (BJ_TEST_ONLY_PIDS).
usage: python tests/live/speedtest.py [ROUNDS]"""
import os, sys, subprocess, time, tempfile, shutil, json, re, socket
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 else 1
APP = "BjTestApp"

def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p

def run_case(name, script, stop_ms, check):
    d = tempfile.mkdtemp(prefix="bjsp_", dir=WORK)
    log, cmd = os.path.join(d, "log.txt"), os.path.join(d, "cmd.txt")
    sc = os.path.join(d, "script.json"); json.dump(script, open(sc, "w"))
    port = free_port()
    ai = subprocess.Popen([sys.executable, os.path.join(HERE, "fakeai.py"), str(port), sc])
    tw = subprocess.Popen([sys.executable, os.path.join(HERE, "testwins.py"), APP, log, cmd, "A"])
    lines = lambda: open(log, encoding="utf-8").read().splitlines() if os.path.exists(log) else []
    t0 = time.time()
    while not any(l.startswith("ready") for l in lines()) and time.time() - t0 < 10: time.sleep(0.1)
    time.sleep(0.4)
    open(cmd, "a").write(f"front A - {APP}\n")
    t0 = time.time()
    while not any(l.startswith("front") for l in lines()) and time.time() - t0 < 3: time.sleep(0.05)
    time.sleep(0.3)
    env = dict(os.environ)
    env.update({"BJ_TEST_ONLY_PIDS": str(tw.pid), "ANTHROPIC_API_KEY": "", "BJ_PROVIDER": "custom",
                "BJ_BASE_URL": f"http://127.0.0.1:{port}/v1", "BJ_PLANNER_MODEL": "fake", "BJ_API_KEY": "x",
                "LOCALAPPDATA": os.path.join(d, "local"), "APPDATA": os.path.join(d, "roaming"),
                "BJ_TRACE_DIR": os.path.join(d, "traces"), "BJ_AUDIT_DIR": d, "BJ_VISION": "never"})
    if stop_ms: env["BJ_TEST_STOP_AFTER_MS"] = str(stop_ms)
    t1 = time.time()
    r = subprocess.run([BJ, "--app", "--title", f"A - {APP}", "do the thing in this window"], input="", capture_output=True, text=True, env=env, timeout=90)
    wall = (time.time() - t1) * 1000
    time.sleep(0.3)
    open(cmd, "a").write("quit\n")
    for p in (tw,):
        try: p.wait(5)
        except Exception: p.kill()
    ai.kill()
    reqs = len(open(sc + ".log").read().splitlines()) if os.path.exists(sc + ".log") else 0
    err = r.stderr
    stop_at = re.search(r"stop pressed at (\d+) ms", err)
    end = re.search(r"(?:after|in) (\d+) ms", err.strip().splitlines()[-1] if err.strip() else "")
    info = {"stop_at": int(stop_at.group(1)) if stop_at else None, "end": int(end.group(1)) if end else None,
            "last": (err.strip().splitlines() or [""])[-1], "requests": reqs, "log": lines(), "wall": wall}
    ok, why = check(info)
    print(f"{'PASS' if ok else 'FAIL'}  {name:<44} {why}" + ("" if ok else f"\n      {info['last']} | requests={reqs} | {info['log'][1:]}"))
    if ok: shutil.rmtree(d, ignore_errors=True)
    return ok

def stopped_fast(limit):
    def check(i):
        if "KILLED" not in i["last"] or i["stop_at"] is None or i["end"] is None:
            return False, "did not stop"
        lag = i["end"] - i["stop_at"]
        return lag <= limit, f"stopped {lag} ms after Stop (limit {limit})"
    return check

R = lambda delay, *lines, gap=0.02: {"delay": delay, "gap": gap, "lines": list(lines)}
CASES = [
    # The model is slow to answer (8 s): Stop must not wait for it.
    ("stop while the AI is thinking", [R(8, '{"done":{}}')], 1500, stopped_fast(300)),
    # The model streams a program slowly: Stop between its lines.
    ("stop between streamed steps", [R(0.2, '{"do":"wait","ms":100}', '{"do":"wait","ms":100}', '{"done":{}}', gap=6)], 1500, stopped_fast(300)),
    # A long wait step: Stop inside it.
    ("stop during a wait step", [R(0.2, '{"do":"wait","ms":5000}', '{"done":{}}')], 1500, stopped_fast(300)),
    # The step changed the window, just not as guessed ("New File" for "Untitled"): no failure, no 3 s wait.
    ("wrong guess of what a step changes", [R(0.1, '{"do":"key","keys":"ctrl+n","then":{"title_re":"Untitled"}}', '{"do":"key","keys":"ctrl+n"}'),
                                            R(0.1, '{"done":{}}')], 0,
     lambda i: (("DONE" in i["last"] and i["requests"] == 2 and sum(l.startswith("ctrln") for l in i["log"]) == 1 and i["end"] < 4000),
                f"{i['last'][:40]} requests={i['requests']} ctrl+n={sum(l.startswith('ctrln') for l in i['log'])}")),
    # The model repeats the same program: stopped after the third time, not after the whole budget.
    ("same steps over and over", [R(0.05, '{"do":"key","keys":"down"}', '{"replan":"x"}')], 0,
     lambda i: (("same steps" in i["last"] and i["requests"] == 3), f"{i['last'][-60:]} requests={i['requests']}")),
]

if __name__ == "__main__":
    total = good = 0
    for k in range(ROUNDS):
        for c in CASES:
            total += 1; good += run_case(*c)
    print(f"=== {good}/{total} passed")
