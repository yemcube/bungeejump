"""Test windows for bungeejump's close tests. One process = one "app".
usage: testwins.py APPNAME LOG CMDFILE TITLE [TITLE...]
Each window logs "closed <title>" on WM_CLOSE and "ctrlw <title>" on Ctrl+W. Ctrl+N renames the window
"New File - APP" (logs "ctrln <title>"), like an app whose new document is not called "Untitled".
Ctrl+Z, Ctrl+Y and Ctrl+Shift+T log "ctrlz", "ctrly", "ctrlshiftt" with the title.
CMDFILE lines: "front <title>" brings that window to the front; "quit" exits."""
import sys, os, ctypes, tkinter as tk
app, log, cmdf, titles = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
u32, k32 = ctypes.windll.user32, ctypes.windll.kernel32
def w(line):
    with open(log, 'a', encoding='utf-8') as f: f.write(line + '\n')
root = tk.Tk(); root.withdraw()
wins = {}
for i, t in enumerate(titles):
    tl = tk.Toplevel(root); full = f"{t} - {app}"; tl.title(full); tl.geometry(f"420x260+{200+i*60}+{150+i*50}")
    tk.Label(tl, text=full, font=("Segoe UI", 14)).pack(expand=True)
    def on_close(tl=tl, full=full):
        w(f"closed {full}"); tl.destroy(); wins.pop(full, None)
        if not wins: root.after(300, root.destroy)
    tl.protocol("WM_DELETE_WINDOW", on_close)
    tl.bind("<Control-w>", lambda e, full=full: w(f"ctrlw {full}"))
    def ctrl_n(e, tl=tl, full=full):
        w(f"ctrln {full}"); tl.title(f"New File - {app}")
    tl.bind("<Control-n>", ctrl_n)
    for key, tag in (("<Control-z>", "ctrlz"), ("<Control-y>", "ctrly"), ("<Control-Shift-T>", "ctrlshiftt")):
        tl.bind(key, lambda e, full=full, tag=tag: w(f"{tag} {full}"))
    wins[full] = tl
def front(full):
    tl = wins.get(full)
    if not tl: return
    tl.deiconify(); tl.lift(); h = int(tl.wm_frame(), 16)
    fg = u32.GetForegroundWindow(); ft = u32.GetWindowThreadProcessId(fg, None); me = k32.GetCurrentThreadId()
    u32.AttachThreadInput(me, ft, True); u32.BringWindowToTop(h); u32.SetForegroundWindow(h); u32.AttachThreadInput(me, ft, False)
    tl.focus_force()
    w(f"front {full} ok={u32.GetForegroundWindow()==h}")
seen = 0
def poll():
    global seen
    try:
        lines = open(cmdf, encoding='utf-8').read().splitlines()
    except FileNotFoundError:
        lines = []
    for ln in lines[seen:]:
        if ln.startswith("front "): front(ln[6:])
        elif ln == "quit": root.destroy(); return
    seen = len(lines)
    root.after(80, poll)
root.after(80, poll)
w(f"ready {app} pid={os.getpid()}")
root.mainloop()
