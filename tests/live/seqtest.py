"""Sequences of requests across several apps: opening them one after another, switching between
overlapping windows, closing, minimizing, snapping, reopening, undoing, with unsaved changes, a busy
app and an always-on-top mini window. The apps are fake (tests/live/fakeapp.py), each a renamed copy
of Python so it has its own process name, and the test's own app list points "open Zeta Notes" at
them: real launches, but only of test apps. BJ_TEST_ONLY_PIDS makes bj refuse every other window.
usage: python tests/live/seqtest.py [ROUNDS] [--ai]   (--ai adds cases that use the AI: run from
D:/bungeejump so bj finds the key in .env; they cost a few cents)"""
import os, sys, subprocess, time, tempfile, shutil, json, ctypes, ctypes.wintypes as wt
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
args = [a for a in sys.argv[1:] if not a.startswith("--")]
ROUNDS = int(args[0]) if args else 1
AI = "--ai" in sys.argv
PYDIR = os.path.dirname(sys.executable)
APPS = {"Zeta Notes": "zetanotes.exe", "Orbit Player": "orbitplayer.exe", "Quill Sketch": "quillsketch.exe"}
Z, O, Q = "Zeta Notes", "Orbit Player", "Quill Sketch"
u32 = ctypes.windll.user32

def windows(pids):
    """Visible top-level windows of the test apps: title -> state, front first."""
    out = []
    def cb(h, _):
        pid = wt.DWORD(); u32.GetWindowThreadProcessId(h, ctypes.byref(pid))
        if pid.value in pids and u32.IsWindowVisible(h):
            n = u32.GetWindowTextLengthW(h); b = ctypes.create_unicode_buffer(n + 1); u32.GetWindowTextW(h, b, n + 1)
            if b.value and " - " in b.value:
                r = wt.RECT(); u32.GetWindowRect(h, ctypes.byref(r))
                out.append((b.value, h, (r.left, r.top, r.right, r.bottom)))
        return True
    u32.EnumWindows(ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)(cb), 0)
    return out

class Rig:
    def __init__(self, name):
        self.d = tempfile.mkdtemp(prefix="bjseq_", dir=WORK)
        self.local = os.path.join(self.d, "local"); os.makedirs(os.path.join(self.local, "bungeejump"))
        bins = os.path.join(self.d, "bin"); os.makedirs(bins)
        for f in os.listdir(PYDIR):
            if f.lower().endswith(".dll"): shutil.copy(os.path.join(PYDIR, f), bins)
        self.procs, self.logs, self.cmds, index = {}, {}, {}, []
        env = dict(os.environ, PYTHONHOME=PYDIR)
        for app, exe in APPS.items():
            key = exe[:-4]
            shutil.copy(os.path.join(PYDIR, "pythonw.exe"), os.path.join(bins, exe))
            self.logs[app] = os.path.join(self.d, key + ".log"); self.cmds[app] = os.path.join(self.d, key + ".cmd")
            self.procs[app] = subprocess.Popen([os.path.join(bins, exe), os.path.join(HERE, "fakeapp.py"), app, self.logs[app], self.cmds[app]], env=env)
            launcher = os.path.join(self.d, key + "_start.pyw")
            open(launcher, "w").write(f"open({self.cmds[app]!r}, 'a').write('launch\\n')\n")
            index.append({"Name": app, "AppID": launcher})
        json.dump(index, open(os.path.join(self.local, "bungeejump", "apps.json"), "w"))
        self.pids = {p.pid for p in self.procs.values()}
        t0 = time.time()
        while not all(os.path.exists(l) and "ready" in open(l).read() for l in self.logs.values()) and time.time() - t0 < 15: time.sleep(0.1)
        self.name = name

    def log(self, app=None):
        out = []
        for a in ([app] if app else APPS):
            if os.path.exists(self.logs[a]): out += open(self.logs[a], encoding="utf-8").read().splitlines()
        return out

    def send(self, app, line, wait=0.35):
        open(self.cmds[app], "a", encoding="utf-8").write(line + "\n"); time.sleep(wait)

    def open_doc(self, app, doc, *flags):
        self.send(app, " ".join(["new", doc, *flags]), 0.5)

    def front(self, app, doc):
        self.send(app, f"front {doc} - {app}", 0.45)

    def texts(self):
        out = {}
        for a in APPS:
            n = len(self.log(a)); self.send(a, "dump", 0)
            t0 = time.time()
            while "dumped" not in self.log(a)[n:] and time.time() - t0 < 3: time.sleep(0.05)
            for l in self.log(a)[n:]:
                if l.startswith("win "):
                    title, st, top, txt = l[4:].split("|", 3); out[title] = (st, top, eval(txt))
        return out

    def bj(self, cmds, stdin="", ai=False, timeout=120):
        env = dict(os.environ)
        env.update({"BJ_TEST_ONLY_PIDS": ",".join(map(str, self.pids)), "LOCALAPPDATA": self.local,
                    "APPDATA": os.path.join(self.d, "roaming"), "BJ_TRACE_DIR": os.path.join(self.d, "traces"), "BJ_AUDIT_DIR": self.d})
        if not ai: env.update({"ANTHROPIC_API_KEY": "", "BJ_API_KEY": ""})
        t0 = time.time()
        r = subprocess.run([BJ, "--app", " ;; ".join(cmds)], input=stdin, capture_output=True, text=True, encoding="utf-8",
                           errors="replace", env=env, timeout=timeout, cwd=os.getcwd() if ai else ROOT)
        self.took = time.time() - t0
        time.sleep(0.8)
        return r

    def state(self):
        wins = windows(self.pids)
        info = self.texts()
        fg = u32.GetForegroundWindow()
        front = next((t for t, h, _ in wins if h == fg), None)
        return {"open": sorted(t for t, _, _ in wins), "front": front, "info": info, "rects": {t: r for t, _, r in wins}}

    def done(self):
        for a, p in self.procs.items():
            self.send(a, "quit", 0)
        for p in self.procs.values():
            try: p.wait(5)
            except Exception: p.kill()

def t(app, doc="Doc1"): return f"{doc} - {app}"

def case(name, setup, cmds, check, stdin="", ai=False):
    rig = Rig(name)
    try:
        setup(rig)
        r = rig.bj(cmds, stdin, ai)
        s = rig.state(); s["log"] = rig.log(); s["took"] = rig.took
        s["alive"] = all(p.poll() is None for p in rig.procs.values())
        bad = check(s)
    except Exception as e:
        bad, r, s = f"error {e!r}", None, {}
    ok = not bad
    print(f"{'PASS' if ok else 'FAIL'}  {name:<58} {s.get('took', 0):5.1f}s" + ("" if ok else f"\n      {bad}\n      open={s.get('open')} front={s.get('front')}\n      " +
          "\n      ".join(l for l in (r.stderr.strip().splitlines()[-8:] if r else []))))
    rig.done()
    if ok: shutil.rmtree(rig.d, ignore_errors=True)
    return ok

def want(open_=None, front=None, closed=None, not_closed=None, extra=None):
    def check(s):
        errs = []
        if open_ is not None and s["open"] != sorted(open_): errs.append(f"open {s['open']} want {sorted(open_)}")
        if front is not None and s["front"] != front: errs.append(f"front {s['front']!r} want {front!r}")
        cl = {l[7:] for l in s["log"] if l.startswith("closed ")}
        if closed is not None and cl != set(closed): errs.append(f"closed {cl} want {set(closed)}")
        if extra: errs += [e for e in [extra(s)] if e]
        if not s["alive"]: errs.append("a test app was killed")
        return "; ".join(errs)
    return check

def three(rig, order=(Z, O, Q)):
    for a in order: rig.open_doc(a, "Doc1")
    for a in order: rig.front(a, "Doc1")

def none(rig): pass

def left_half(s):
    r = s["rects"].get(t(Q)); sw = u32.GetSystemMetrics(0)
    if not r or not (r[0] <= 10 and abs((r[2] - r[0]) - sw / 2) < sw * 0.08): return f"Quill not on the left half: {r}"

def mins(*titles):
    return lambda s: next((f"{x} is {s['info'].get(x, ('gone',))[0]}, want min" for x in titles if s["info"].get(x, ("",))[0] != "min"), None)

def normal(*titles):
    return lambda s: next((f"{x} is {s['info'].get(x, ('gone',))[0]}, want normal" for x in titles if s["info"].get(x, ("",))[0] != "normal"), None)

def no(word):
    return lambda s: next((f"log has {l!r}" for l in s["log"] if l.startswith(word)), None)

CASES = [
    # Opening apps one after another
    ("open 3 apps one after another", none, ["open zeta notes", "open orbit player", "open quill sketch"],
     want([t(Z), t(O), t(Q)], t(Q))),
    ("one sentence: open A, then B and then C", none, ["open zeta notes, then open orbit player and then open quill sketch"],
     want([t(Z), t(O), t(Q)], t(Q))),
    ("misheard app name: open zeta note", none, ["open zeta note"], want([t(Z)], t(Z))),
    ("open the same app twice: a second window", none, ["open zeta notes", "open zeta notes"], want([t(Z), t(Z, "Doc2")], t(Z, "Doc2"))),
    ("open it, do it again", none, ["open orbit player", "do it again"], want([t(O), t(O, "Doc2")], t(O, "Doc2"))),
    # Overlapping windows
    ("switch to the app at the bottom of the stack", three, ["switch to zeta notes"], want([t(Z), t(O), t(Q)], t(Z))),
    ("switch to a minimized app restores it", lambda r: (three(r), r.send(O, f"min {t(O)}")), ["switch to orbit player"],
     want([t(Z), t(O), t(Q)], t(O), extra=normal(t(O)))),
    ("switch to a misheard name: orbit layer", three, ["switch to orbit layer"], want([t(Z), t(O), t(Q)], t(O))),
    ("switch to an app that is not open launches it", lambda r: (r.open_doc(Z, "Doc1"), r.front(Z, "Doc1")), ["switch to quill sketch"],
     want([t(Z), t(Q)], t(Q))),
    ("switch back and forth, then close it", three, ["switch to zeta notes", "switch to orbit player", "close it"],
     want([t(Z), t(Q)], closed=[t(O)])),
    ("app with an always-on-top mini window: close it", lambda r: (three(r, (Z, Q)), r.open_doc(O, "Mini", "overlay"), r.front(Q, "Doc1")),
     ["close it"], want([t(Z), t(O, "Mini")], closed=[t(Q)])),
    ("app on top + its mini window: switch to it", lambda r: (r.open_doc(O, "Mini", "overlay"), three(r, (O, Z))), ["switch to orbit player"],
     want([t(Z), t(O), t(O, "Mini")], t(O))),
    # Closing
    ("close it: only the top window of the stack", three, ["close it"], want([t(Z), t(O)], closed=[t(Q)])),
    ("close it three times: one window each time", three, ["close it", "close it", "close it"], want([], closed=[t(Z), t(O), t(Q)])),
    ("close <app> under another app", three, ["close orbit player"], want([t(Z), t(Q)], t(Q), closed=[t(O)])),
    ("close <app> that is not open: nothing closes", lambda r: three(r, (Z, Q)), ["close orbit player"], want([t(Z), t(Q)], closed=[])),
    ("close two apps in one sentence", three, ["close quill sketch and orbit player"], want([t(Z)], closed=[t(Q), t(O)])),
    ("quit an app with 2 windows: both, others stay", lambda r: (three(r), r.open_doc(Z, "Doc2"), r.front(Q, "Doc1")), ["quit zeta notes"],
     want([t(O), t(Q)], closed=[t(Z), t(Z, "Doc2")])),
    ("unsaved changes: close it never discards", lambda r: (r.open_doc(Z, "Draft", "dirty"),), ["close it"],
     lambda s: want(closed=[])(s) or no("discarded")(s) or (None if any(l.startswith("dialog") for l in s["log"]) else "no save dialog shown")),
    ("busy app ignores close: no kill, no hang", lambda r: (r.open_doc(Q, "Busy", "stubborn"),), ["close it"],
     lambda s: want([t(Q, "Busy")], closed=[])(s) or (f"took {s['took']:.0f}s" if s["took"] > 20 else None)),
    # Minimize, maximize, snap
    ("minimize two, undo both", three, ["minimize it", "minimize it", "undo the last two things"],
     want([t(Z), t(O), t(Q)], extra=normal(t(Q), t(O)))),
    ("maximize, then restore it", three, ["maximize it", "restore it"], want([t(Z), t(O), t(Q)], t(Q), extra=normal(t(Q)))),
    ("snap it to the left half", three, ["put it on the left"], want([t(Z), t(O), t(Q)], t(Q), extra=left_half)),
    ("minimize it, then bring it back", three, ["minimize it", "bring it back"], want([t(Z), t(O), t(Q)], t(Q), extra=normal(t(Q)))),
    # Reopen, undo, redo across apps
    ("close it, open it again", three, ["close it", "open it again"], want([t(Z), t(O), t(Q, "Doc2")], t(Q, "Doc2"), closed=[t(Q)])),
    ("open 2 apps, close both, undo the last two", none, ["open zeta notes", "open orbit player", "close it", "close it", "undo the last two things"],
     want([t(Z, "Doc2"), t(O, "Doc2")], closed=[t(Z), t(O)])),
    ("open an app, undo: it closes", lambda r: (r.open_doc(Z, "Doc1"), r.front(Z, "Doc1")), ["open quill sketch", "undo"],
     want([t(Z)], t(Z), closed=[t(Q)])),
    ("close, undo, redo", three, ["close it", "undo", "redo"], want([t(Z), t(O)], closed=[t(Q), t(Q, "Doc2")])),
    ("long chain of 8 requests", none, ["open zeta notes", "open orbit player", "open quill sketch", "switch to zeta notes", "minimize it",
                                         "close orbit player", "switch to zeta notes", "snap it to the right"],
     want([t(Z), t(Q)], t(Z), closed=[t(O)], extra=normal(t(Z)))),
    ("bring it back: the last thing closed or hidden", three, ["minimize it", "switch to zeta notes", "close orbit player", "bring it back"],
     want([t(Z), t(O, "Doc2"), t(Q)], t(O, "Doc2"), closed=[t(O)], extra=mins(t(Q)))),
]

def apptext(s, app):
    return " ".join(v[2] for k, v in s["info"].items() if k.endswith(" - " + app)).lower()

def wrote(app, word, windows=None):
    def check(s):
        n = apptext(s, app).count(word)
        if n != 1: return f"{app}: {word!r} {n} times in {apptext(s, app)!r}"
        if windows is not None:
            k = sum(1 for x in s["open"] if x.endswith(" - " + app))
            if k != windows: return f"{app}: {k} windows, want {windows} (a second copy was started)"
    return check

AI_CASES = [
    ("AI: open an app and write a list", none, ["open zeta notes and write milk, eggs and bread"],
     lambda s: want([t(Z)])(s) or (None if all(apptext(s, Z).count(w) == 1 for w in ("milk", "eggs", "bread")) else f"text {apptext(s, Z)!r}")),
    ("AI: write in two open apps, one sentence", lambda r: three(r, (Z, Q)), ["write hello in zeta notes, then switch to quill sketch and write world"],
     lambda s: wrote(Z, "hello", 1)(s) or wrote(Q, "world", 1)(s)),
    ("AI: write in an app under another one", lambda r: three(r, (Z, O, Q)), ["write the word banana in zeta notes"],
     lambda s: wrote(Z, "banana", 1)(s) or (None if "banana" not in apptext(s, Q) + apptext(s, O) else "typed into the wrong app")),
    ("AI: undo what the AI typed", lambda r: (r.open_doc(Z, "Doc1"), r.front(Z, "Doc1")), ["type good morning", "undo"],
     lambda s: None if "good morning" not in s["info"].get(t(Z), ("", "", ""))[2].lower() else f"text still {s['info'].get(t(Z))}"),
]

fails = total = 0
for rnd in range(ROUNDS):
    print(f"--- round {rnd+1}")
    for c in ([] if "--only-ai" in sys.argv else CASES) + (AI_CASES if AI else []):
        total += 1
        if not case(*c[:3], c[3], ai=c in AI_CASES): fails += 1
print(f"=== {total - fails}/{total} passed")
sys.exit(1 if fails else 0)
