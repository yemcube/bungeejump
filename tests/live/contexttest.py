"""Does screen context help speech recognition? Each phrase (ctx_phrases.tsv: key, said, word that
must be heard, screen context) is spoken by Windows voices (clean and with room noise) and heard
with and without the context the app gives Whisper (BJ_VOICE_CONTEXT). The last rows are controls:
words not on the screen must not be pulled toward it.
usage: python tests/live/contexttest.py"""
import os, sys, subprocess, tempfile, re
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live", "ctx")
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
sys.path.insert(0, HERE)
import noise
rows = [l.rstrip("\n").split("\t") for l in open(os.path.join(HERE, "ctx_phrases.tsv"), encoding="utf-8") if l.strip()]
if not os.path.isdir(os.path.join(WORK, "wav")) or len(os.listdir(os.path.join(WORK, "wav"))) < len(rows):
    os.makedirs(os.path.join(WORK, "wav"), exist_ok=True)
    tsv = os.path.join(WORK, "said.tsv")
    open(tsv, "w", encoding="utf-8").write("".join(f"{r[0]}\t{r[1]}\tx\n" for r in rows))
    subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "synth.ps1"), "-Tsv", tsv, "-OutDir", os.path.join(WORK, "wav")], check=True)
    noise.add(os.path.join(WORK, "wav"), os.path.join(WORK, "wavn"))
norm = lambda s: re.sub(r"[^a-z0-9 ]", "", s.lower().replace("-", " "))
score = {"without": 0, "with": 0}
total = 0
for key, said, want, ctx in rows:
    files = [os.path.join(WORK, d, f) for d in ("wav", "wavn") for f in sorted(os.listdir(os.path.join(WORK, d))) if f.rsplit("_", 1)[0] == key]
    heard = {}
    for cond in ("without", "with"):
        env = dict(os.environ, LOCALAPPDATA=os.path.join(WORK, "vloc"), ANTHROPIC_API_KEY="")
        env.pop("BJ_VOICE_CONTEXT", None)
        if cond == "with": env["BJ_VOICE_CONTEXT"] = ctx
        r = subprocess.run([BJ, "listen", "--always", "--dry", "--file", ",".join(files)], capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, cwd=ROOT, timeout=600)
        heard[cond] = [l.split("\t")[1] for l in r.stdout.splitlines() if "\t" in l]
    for i, f in enumerate(files):
        total += 1
        line = []
        for cond in ("without", "with"):
            h = heard[cond][i] if i < len(heard[cond]) else ""
            ok = norm(want) in norm(h).replace(" ", "") or norm(want) in norm(h)
            score[cond] += ok
            line.append(f"{'ok ' if ok else 'BAD'} {h[:42]!r:<46}")
        print(f"{os.path.basename(os.path.dirname(f))}/{os.path.basename(f):<26} " + " | ".join(line))
print(f"\nwithout context: {score['without']}/{total}   with context: {score['with']}/{total}")

# Noise and silence must stay empty with screen words in the prompt (no made-up words).
import wave, random, struct
made = 0
for name, amp in (("silence", 0), ("hiss", 300), ("noise", 1500)):
    f = os.path.join(WORK, f"only_{name}.wav")
    with wave.open(f, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
        rnd = random.Random(7)
        w.writeframes(b"".join(struct.pack("<h", int(rnd.gauss(0, amp))) for _ in range(16000 * 3)))
    env = dict(os.environ, LOCALAPPDATA=os.path.join(WORK, "vloc"), ANTHROPIC_API_KEY="", BJ_VOICE_CONTEXT=rows[0][3])
    r = subprocess.run([BJ, "listen", "--always", "--dry", "--file", f], capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, cwd=ROOT, timeout=300)
    heard = " ".join(l.split("\t")[1] for l in r.stdout.splitlines() if "\t" in l).strip()
    made += bool(heard)
    print(f"{name:<8} with context -> {heard!r}")
print(f"made-up words from noise: {made}/3")
