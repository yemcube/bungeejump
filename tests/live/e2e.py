"""End to end: the real app hears "Close it." / "Close the app on top." (Indian and British English
voices, one with room noise) while only our Tk test windows are open to it (BJ_TEST_ONLY_PIDS).
usage: python tests/live/e2e.py [ROUNDS]    (run voicetest.py first: it makes the speech files)"""
import os, sys, subprocess, time, shutil, json
import tempfile, wave
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
GUI = os.environ.get("BJ_GUI_EXE") or os.path.join(ROOT, "target", "release", "bungeejump.exe")
SETTINGS = '{"aura":true,"background":false,"base_url":"","compact":true,"diary":true,"fast_model":false,"key_only":false,"live_captions":true,"mic":null,"mode":0,"model":"","onboarded":true,"provider":"","show_targets":true,"silence_ms":450,"speak":true,"takeover":true,"talk_key":0,"verify":0,"wake":false}'

def padded(src, dst):
    """The phrase with 3 s of silence before and 9 s after: the app's microphone plays the file once."""
    w = wave.open(src); sr = w.getframerate(); x = w.readframes(w.getnframes()); w.close()
    sil = b"\x00\x00" * int(sr * 3)
    o = wave.open(dst, "wb"); o.setnchannels(1); o.setsampwidth(2); o.setframerate(sr); o.writeframes(sil + x + sil * 3); o.close()
    return dst
def once(tag, order, wav, want_closed):
    d = os.path.join(WORK, "e2e_" + tag)
    link = os.path.join(d, "home", "models")
    if os.path.lexists(link): os.rmdir(link)  # the junction only, never the models behind it
    assert not os.path.exists(link)
    shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
    os.makedirs(os.path.join(d, "appdata", "bungeejump", "data"))
    with open(os.path.join(d, "appdata", "bungeejump", "data", "app.ron"), "w", encoding="utf-8") as f:
        f.write("{\n    \"settings2\": " + json.dumps(SETTINGS) + ",\n}\n")
    log, cmd = os.path.join(d, "log.txt"), os.path.join(d, "cmd.txt")
    tw = subprocess.Popen([sys.executable, os.path.join(HERE, "testwins.py"), "BjTestApp", log, cmd, "A", "B", "C"])
    lines = lambda: open(log, encoding="utf-8").read().splitlines() if os.path.exists(log) else []
    t0 = time.time()
    while not lines() and time.time() - t0 < 10: time.sleep(0.1)
    time.sleep(0.5)
    for t in order:
        n = len(lines()); open(cmd, "a").write(f"front {t} - BjTestApp\n")
        t1 = time.time()
        while len(lines()) == n and time.time() - t1 < 3: time.sleep(0.05)
        time.sleep(0.2)
    env = dict(os.environ, BJ_HOME=os.path.join(d, "home"), APPDATA=os.path.join(d, "appdata"), LOCALAPPDATA=os.path.join(d, "local"),
               BJ_MIC_FILE=wav, BJ_TEST_ONLY_PIDS=str(tw.pid), ANTHROPIC_API_KEY="")
    os.makedirs(env["BJ_HOME"], exist_ok=True)
    subprocess.run(["cmd", "/c", "mklink", "/J", os.path.join(env["BJ_HOME"], "models"), os.path.realpath(os.path.join(ROOT, "models"))], capture_output=True)
    g = subprocess.Popen([GUI, "--bar"], env=env, cwd=env["BJ_HOME"], stderr=open(os.path.join(d, "gui.err"), "w"))
    t0 = time.time()
    while time.time() - t0 < 60 and not any(l.startswith("closed") for l in lines()): time.sleep(0.25)
    time.sleep(1.5)
    subprocess.run(["taskkill", "/T", "/F", "/PID", str(g.pid)], capture_output=True)
    open(cmd, "a").write("quit\n")
    try: tw.wait(5)
    except Exception: tw.kill()
    closed = {l[7:] for l in lines() if l.startswith("closed ")}
    diary = os.path.join(env["LOCALAPPDATA"], "bungeejump", "diary.jsonl")
    evs = [json.loads(l) for l in open(diary, encoding="utf-8")] if os.path.exists(diary) else []
    said = [(e.get("text"), e.get("kind")) for e in evs if e["ev"] == "heard"]
    res = [e.get("outcome") for e in evs if e["ev"] == "result"]
    os.rmdir(os.path.join(env["BJ_HOME"], "models"))  # drop the junction right away
    ok = closed == set(want_closed)
    print(f"{'PASS' if ok else 'FAIL'} {tag}: closed={sorted(closed)} heard={said} result={res}")
    return ok
n = int(sys.argv[1]) if len(sys.argv) > 1 else 1
W = lambda *p: os.path.join(WORK, *p)
cases = [("close_it", ["A", "B", "C"], padded(W("wav", "close_it_Ravi.wav"), W("e2e_close_it.wav")), {"C - BjTestApp"}),
         ("close_top", ["C", "A", "B"], padded(W("wav", "close_top_Heera.wav"), W("e2e_close_top.wav")), {"B - BjTestApp"}),
         ("close_it_noisy", ["B", "C", "A"], padded(W("wavn", "close_it_George.wav"), W("e2e_close_it_noisy.wav")), {"A - BjTestApp"})]
good = sum(once(f"{c[0]}_{i}", *c[1:]) for i in range(n) for c in cases)
print(f"=== {good}/{n*len(cases)}")
