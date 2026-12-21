"""Pop-ups and hover layers on a web page, in an isolated Edge (own profile, no extensions; never
the user's browser). Checks that an open dropdown list's options reach the SCREEN digest, and (with
the real planner, Haiku from D:/bungeejump/.env) that a dropdown choice and a hover-only menu item work.
usage: python tests/live/poptest.py [ROUNDS] [--no-ai]"""
import os, sys, subprocess, time, tempfile, shutil, ctypes, json
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
ENV_DIR = os.environ.get("BJ_ENV_DIR", "D:/bungeejump")
ROUNDS = int(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1].isdigit() else 1
AI = "--no-ai" not in sys.argv
u32 = ctypes.windll.user32
PAGE = """<!doctype html><html><head><title>PopTest</title><style>
body{font:16px Segoe UI;margin:30px} .menu{display:inline-block;position:relative;padding:8px 14px;background:#eee}
.menu .sub{display:none;position:absolute;top:36px;left:0;background:#fff;border:1px solid #999;padding:6px}
.menu:hover .sub{display:block} .sub a{display:block;padding:6px 10px}
</style></head><body>
<h3>Seat picker</h3>
<label>Row <select id=row onchange="document.title='Picked '+this.value">
<option>Pick a row</option><option>Row Alpha</option><option>Row Bravo</option><option>Row Charlie</option><option>Row Delta</option></select></label>
<p></p><div class=menu id=more>More options</div><div id=sub></div>
<script>
// The menu exists only once the mouse rests on "More options" (as on many sites).
function pick() { document.title = 'Hidden chosen'; return false; }
document.getElementById('more').addEventListener('mouseenter', function () {
  document.getElementById('sub').innerHTML = '<a href="#" onclick="return pick()">Hidden Item</a> <a href="#">Other Item</a>';
});
</script>
<script>document.getElementById('row').focus()</script>
</body></html>"""

def title_of(pid):
    out = []
    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def cb(h, l):
        p = ctypes.c_ulong(); u32.GetWindowThreadProcessId(h, ctypes.byref(p))
        if p.value == pid and u32.IsWindowVisible(h):
            n = u32.GetWindowTextLengthW(h)
            if n:
                b = ctypes.create_unicode_buffer(n + 1); u32.GetWindowTextW(h, b, n + 1); out.append((h, b.value))
        return True
    u32.EnumWindows(cb, 0)
    return [x for x in out if "PopTest" in x[1] or "Picked" in x[1] or "Hidden" in x[1]]

def start(d):
    html = os.path.join(d, "page.html"); open(html, "w", encoding="utf-8").write(PAGE)
    prof = os.path.join(d, "edgeprof")
    e = subprocess.Popen([EDGE, f"--user-data-dir={prof}", "--no-first-run", "--no-default-browser-check", "--disable-extensions",
                          "--disable-sync", "--new-window", "--window-size=900,600", "--window-position=200,120", "file:///" + html.replace("\\", "/")])
    t0 = time.time()
    while time.time() - t0 < 20 and not title_of(e.pid): time.sleep(0.2)
    time.sleep(1.5)
    w = title_of(e.pid)
    if not w: raise SystemExit("Edge test window did not appear")
    h = w[0][0]
    u32.ShowWindow(h, 9); u32.SetForegroundWindow(h)
    u32.SetCursorPos(1000, 650)  # inside the test window, away from the page's hover menu
    time.sleep(0.4)
    return e, h

def env_for(d, pid):
    env = {k: v for k, v in os.environ.items() if k != "ANTHROPIC_API_KEY"}
    env.update({"BJ_TEST_ONLY_PIDS": str(pid), "BJ_BROWSER_PIDS": str(pid), "BJ_VISION": "never", "LOCALAPPDATA": os.path.join(d, "local"),
                "APPDATA": os.path.join(d, "roaming"), "BJ_HOME": os.path.join(d, "home"), "BJ_TRACE_DIR": os.path.join(d, "traces"), "BJ_AUDIT_DIR": d})
    return env

def key(vk_seq):
    for vks in vk_seq:
        for vk in vks: u32.keybd_event(vk, 0, 0, 0)
        for vk in reversed(vks): u32.keybd_event(vk, 0, 2, 0)
        time.sleep(0.15)

def front_title():
    """The window in front now (to tell a lost focus from a bug when a case fails)."""
    import ctypes
    u = ctypes.windll.user32
    h = u.GetForegroundWindow()
    b = ctypes.create_unicode_buffer(256)
    u.GetWindowTextW(h, b, 256)
    return b.value[:60]

def case_digest(d):
    e, h = start(d)
    try:
        # Let the page get ready for keys first (this case is about reading the list, not loading).
        subprocess.run([BJ, "digest", "--title", "PopTest"], capture_output=True, env=env_for(d, e.pid), timeout=30)
        time.sleep(0.8)
        # Open the list as the planner would: press the dropdown.
        prog = os.path.join(d, "open.jsonl")
        open(prog, "w").write('{"do":"press","target":{"role":"combobox","name":"Row"}}\n{"done":{}}\n')
        subprocess.run([BJ, "run", "--title", "PopTest", prog], capture_output=True, env=env_for(d, e.pid), timeout=60)
        time.sleep(0.8)
        r = subprocess.run([BJ, "digest", "--title", "PopTest"], capture_output=True, text=True, encoding="utf-8", errors="replace", env=env_for(d, e.pid), timeout=30)
        txt = r.stdout
        ok = "Row Charlie" in txt and not any(l.endswith("(its items follow)\"") for l in txt.splitlines()[-1:])
        return ok, f"options_listed={'Row Charlie' in txt}" + ("" if ok else f" front={front_title()!r}")
    finally:
        e.kill()

def case_ai(d, intent, want_title):
    e, h = start(d)
    try:
        r = subprocess.run([BJ, "--app", "--title", "PopTest", intent], input="", capture_output=True, text=True, encoding="utf-8", errors="replace",
                           env=env_for(d, e.pid), cwd=ENV_DIR, timeout=120)
        time.sleep(0.5)
        t = [x[1] for x in title_of(e.pid)]
        last = (r.stderr.strip().splitlines() or ["?"])[-1]
        ok = any(want_title in x for x in t)
        return ok, f"titles={t} | {last[:140]}" + ("" if ok else f" | front={front_title()!r}")
    finally:
        e.kill()

CASES = [("open dropdown: its options are in the digest", lambda d: case_digest(d))]
if AI:
    CASES += [
        ("AI: pick a row from the dropdown", lambda d: case_ai(d, "pick Row Charlie in the row list", "Picked Row Charlie")),
        ("AI: hover menu item", lambda d: case_ai(d, "click Hidden Item under More options", "Hidden chosen")),
    ]
fails = total = 0
for rnd in range(ROUNDS):
    for name, f in CASES:
        d = tempfile.mkdtemp(prefix="bjpop_")
        try:
            ok, info = f(d)
        except Exception as ex:
            ok, info = False, repr(ex)
        total += 1; fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} r{rnd+1} {name:<46} {info}", flush=True)
        time.sleep(1)
        if not os.environ.get("BJ_KEEP"): shutil.rmtree(d, ignore_errors=True)
        else: print("   kept", d)
print(f"=== {total-fails}/{total} passed")
sys.exit(1 if fails else 0)
