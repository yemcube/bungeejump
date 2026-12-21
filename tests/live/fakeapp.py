"""A fake desktop app for bungeejump's sequence tests (seqtest.py). One process = one app; the test
runs it as a renamed copy of Python, so each app has its own process name, like real apps.
usage: fakeapp.py APPNAME LOG CMDFILE
It starts with no window (as if not running). CMDFILE lines:
  new DOC [dirty] [stubborn] [overlay]   a window "DOC - APPNAME" with a text box
      dirty:    closing it asks "Save changes?" (Save / Don't Save / Cancel), as editors do
      stubborn: it ignores the close request (a busy app)
      overlay:  a small always-on-top tool window that never takes focus (a mini player)
  launch      what starting the app does: a new window "Doc N - APPNAME" (see the launcher .pyw)
  front TITLE / min TITLE / max TITLE
  dump        logs "win TITLE|state|topmost|text" for each window
  quit
LOG lines: ready, opened T, closed T, refused T, dialog T, saved T, discarded T, cancelled T,
ctrlz T, ctrly T, ctrlw T, win ..."""
import sys, os, ctypes, tkinter as tk
app, log, cmdf = sys.argv[1], sys.argv[2], sys.argv[3]
u32, k32 = ctypes.windll.user32, ctypes.windll.kernel32
def w(line):
    with open(log, 'a', encoding='utf-8') as f: f.write(line + '\n')
root = tk.Tk(); root.withdraw()
wins = {}; count = [0]

def new(doc, flags=()):
    full = f"{doc} - {app}"
    tl = tk.Toplevel(root); tl.title(full)
    i = len(wins)
    if "overlay" in flags:
        tl.geometry(f"260x120+{1100}+{80 + i * 30}"); tl.attributes("-topmost", True)
        tl.attributes("-toolwindow", True)
        h = int(tl.wm_frame(), 16)
        GWL_EXSTYLE, WS_EX_NOACTIVATE = -20, 0x08000000
        u32.SetWindowLongW(h, GWL_EXSTYLE, u32.GetWindowLongW(h, GWL_EXSTYLE) | WS_EX_NOACTIVATE)
    else:
        tl.geometry(f"520x320+{220 + (count[0] % 6) * 70}+{140 + (count[0] % 6) * 50}")
    count[0] += 1
    txt = tk.Text(tl, undo=True, font=("Segoe UI", 12)); txt.pack(expand=True, fill="both")
    if "dirty" in flags: txt.insert("1.0", "unsaved notes")
    def close():
        if "stubborn" in flags:
            w(f"refused {full}"); return
        if "dirty" in flags:
            ask(tl, full); return
        gone(tl, full)
    tl.protocol("WM_DELETE_WINDOW", close)
    for key, tag in (("<Control-z>", "ctrlz"), ("<Control-y>", "ctrly"), ("<Control-w>", "ctrlw")):
        tl.bind(key, lambda e, full=full, tag=tag: w(f"{tag} {full}"))
    wins[full] = (tl, txt)
    w(f"opened {full}")
    if "overlay" not in flags:
        front(full)

def gone(tl, full):
    w(f"closed {full}"); tl.destroy(); wins.pop(full, None)

def ask(tl, full):
    d = tk.Toplevel(tl); d.title(app); d.transient(tl); d.geometry("+%d+%d" % (tl.winfo_rootx() + 60, tl.winfo_rooty() + 60))
    tk.Label(d, text=f"Save changes to {full.split(' - ')[0]}?", font=("Segoe UI", 11)).pack(padx=20, pady=12)
    row = tk.Frame(d); row.pack(pady=8)
    def act(what):
        w(f"{what} {full}"); d.destroy()
        if what != "cancelled": gone(tl, full)
    tk.Button(row, text="Save", command=lambda: act("saved")).pack(side="left", padx=4)
    tk.Button(row, text="Don't Save", command=lambda: act("discarded")).pack(side="left", padx=4)
    tk.Button(row, text="Cancel", command=lambda: act("cancelled")).pack(side="left", padx=4)
    d.protocol("WM_DELETE_WINDOW", lambda: act("cancelled"))
    d.grab_set(); d.lift(); d.focus_force()
    w(f"dialog {full}")

def front(full):
    v = wins.get(full)
    if not v: return
    tl = v[0]; tl.deiconify(); tl.lift(); h = int(tl.wm_frame(), 16)
    fg = u32.GetForegroundWindow(); ft = u32.GetWindowThreadProcessId(fg, None); me = k32.GetCurrentThreadId()
    u32.AttachThreadInput(me, ft, True); u32.BringWindowToTop(h); u32.SetForegroundWindow(h); u32.AttachThreadInput(me, ft, False)
    v[1].focus_force()

def dump():
    for full, (tl, txt) in list(wins.items()):
        h = int(tl.wm_frame(), 16)
        st = "min" if u32.IsIconic(h) else "max" if u32.IsZoomed(h) else "normal"
        top = "top" if tl.attributes("-topmost") else ""
        w(f"win {full}|{st}|{top}|{txt.get('1.0', 'end').strip()!r}")
    w("dumped")

seen = 0
def poll():
    global seen
    try: lines = open(cmdf, encoding='utf-8').read().splitlines()
    except FileNotFoundError: lines = []
    for ln in lines[seen:]:
        p = ln.split(" ")
        if p[0] == "new": new(p[1], p[2:])
        elif p[0] == "launch": new(f"Doc{count[0] + 1}")
        elif p[0] in ("front", "min", "max"):
            full = ln.split(" ", 1)[1]
            if p[0] == "front": front(full)
            elif full in wins: wins[full][0].iconify() if p[0] == "min" else wins[full][0].state("zoomed")
            w(f"{p[0]} {full}")
        elif p[0] == "dump": dump()
        elif p[0] == "quit": root.destroy(); return
    seen = len(lines)
    root.after(60, poll)
root.after(60, poll)
w(f"ready {app} pid={os.getpid()}")
root.mainloop()
