"""Room noise and other voices. Does bungeejump still hear spoken commands through a fan, a keyboard
or people talking, and does it stay quiet when there is only noise?

Every clip is streamed through the live speech detector (BJ_VOICE_SEGMENT: noise filter, Silero,
level gate), then Whisper, the same way the microphone's sound is. Commands are voicetest's Windows
voices (phrases.tsv), mixed with made-up noise:
  fan      brown + pink noise, 5 dB below the speech
  kbd      typing clicks
  talk     two other Windows voices reading unrelated sentences, 12 dB below the speech
Noise alone (20 s each): fan, typing, hum, music-like tones, far talk (a TV across the room) and
near talk (a TV close by).

Nothing runs on the desktop (--dry, no API key, its own LOCALAPPDATA).
usage: python tests/live/noisetest.py [NAME=VALUE ...]   environment for bj, e.g. BJ_VOICE_DENOISE=0"""
import os, sys, subprocess, tempfile, wave
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
NOISE = os.path.join(WORK, "noise")
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
SR = 16000
TALK = [
    "Good evening, and welcome to the news at nine.",
    "The weather today will be warm with a chance of rain later in the week.",
    "Our next guest has travelled all the way from Chennai to be with us.",
    "Prices of vegetables went up again this month in most cities.",
    "So I told him to close the shop early and come home for dinner.",
    "Open the door, she said, and let the light come in.",
    "The match was stopped after the second innings because of bad light.",
    "Scientists say the new bridge will cut travel time by half.",
    "Thank you so much for watching, and do not forget to subscribe.",
    "Next up, a look at the cars that are selling best this year.",
    "Tell me what you think about the new song in the comments.",
    "He played the guitar every evening until the neighbours complained.",
]


def read(path):
    w = wave.open(path)
    x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
    if w.getnchannels() == 2:
        x = x[::2]
    sr = w.getframerate()
    w.close()
    if sr != SR:
        x = np.interp(np.arange(0, len(x), sr / SR), np.arange(len(x)), x).astype(np.float32)
    return x


def write(path, x):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    w = wave.open(path, "wb")
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(SR)
    w.writeframes((np.clip(x, -1, 1) * 32767).astype(np.int16).tobytes())
    w.close()


def rms(x):
    return float(np.sqrt(np.mean(x * x))) or 1e-9


def at_db(x, db):
    return x * (10 ** (db / 20) / rms(x))


def fan(n, rng):
    w = rng.standard_normal(n).astype(np.float32)
    brown = np.cumsum(w); brown -= np.convolve(brown, np.ones(801) / 801, "same")
    pink = np.convolve(w, np.exp(-np.arange(64) / 8), "same")
    return at_db(brown, -20) + at_db(pink, -26)


def typing(n, rng):
    x = np.zeros(n, np.float32)
    t = int(rng.integers(800, 3000))
    while t < n - 400:
        k = int(rng.integers(120, 320))
        x[t:t + k] += rng.standard_normal(k).astype(np.float32) * np.exp(-np.arange(k) / 40) * rng.uniform(0.1, 0.35)
        t += int(rng.integers(1300, 4500))
    return x


def hum(n, rng):
    t = np.arange(n) / SR
    return sum(np.sin(2 * np.pi * 50 * h * t) / h for h in (1, 2, 3, 5)).astype(np.float32) * 0.02 + fan(n, rng) * 0.05


def music(n, rng):
    t = np.arange(n) / SR
    x = np.zeros(n, np.float32)
    step = SR // 2
    for s in range(0, n, step):
        f0 = 110 * 2 ** (rng.integers(0, 24) / 12)
        seg = t[s:s + step] - t[s]
        env = np.exp(-seg * 3)
        x[s:s + step] = sum(np.sin(2 * np.pi * f0 * h * seg) / h for h in (1, 2, 3, 4)) * env
    return at_db(x, -26)


def talk_track(n, rng):
    """Other people talking: the TALK sentences by two voices, back to back."""
    d = os.path.join(NOISE, "talk_src")
    if not os.path.isdir(d) or len(os.listdir(d)) < len(TALK) * 2:
        os.makedirs(d, exist_ok=True)
        tsv = os.path.join(NOISE, "talk.tsv")
        open(tsv, "w", encoding="utf-8").write("".join(f"t{i:02d}\t{s}\tx\n" for i, s in enumerate(TALK)))
        subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "synth.ps1"), "-Tsv", tsv, "-OutDir", d], check=True)
    parts = [read(os.path.join(d, f)) for f in sorted(os.listdir(d)) if f.endswith(("_George.wav", "_Zira.wav"))]
    rng.shuffle(parts)
    x = np.concatenate([np.concatenate([p, np.zeros(int(SR * 0.15), np.float32)]) for p in parts])
    while len(x) < n:
        x = np.concatenate([x, x])
    o = int(rng.integers(0, len(x) - n))
    return x[o:o + n]


def build():
    src = os.path.join(WORK, "wav")
    if not os.path.isdir(src) or not os.listdir(src):
        sys.exit("run tests/live/voicetest.py once first (it makes the command clips)")
    rng = np.random.default_rng(7)
    for f in sorted(os.listdir(src)):
        s = at_db(read(os.path.join(src, f)), -22)
        pad = np.zeros(SR, np.float32)
        x = np.concatenate([pad, s, pad])
        n = len(x)
        write(os.path.join(NOISE, "clean", f), x)
        write(os.path.join(NOISE, "fan", f), x + at_db(fan(n, rng), -27))
        write(os.path.join(NOISE, "kbd", f), x + typing(n, rng))
        write(os.path.join(NOISE, "talk", f), x + at_db(talk_track(n, rng), -34))
    n = SR * 20
    for name, x in [("fan", at_db(fan(n, rng), -40)), ("typing", typing(n, rng)), ("hum", hum(n, rng)), ("music", music(n, rng)),
                    ("far_talk", at_db(talk_track(n, rng), -42)), ("near_talk", at_db(talk_track(n, rng), -26))]:
        write(os.path.join(NOISE, "only", name + ".wav"), x)
    open(os.path.join(NOISE, "built"), "w").write("2")


def run(files, extra):
    env = dict(os.environ, LOCALAPPDATA=os.path.join(WORK, "vloc"), APPDATA=os.path.join(WORK, "vroam"), ANTHROPIC_API_KEY="",
               BJ_VOICE_SEGMENT="1", BJ_VOICE_VOCAB="Open Figma, Chrome, Paint, ChatGPT, Claude, Gmail.", BJ_VOICE_FRONT="ChatGPT")
    env.update(extra)
    r = subprocess.run([BJ, "listen", "--always", "--dry", "--file", ",".join(files)], capture_output=True, text=True, encoding="utf-8", errors="replace", env=env, cwd=ROOT, timeout=1800)
    rows = [l.split("\t") for l in r.stdout.splitlines() if "\t" in l]
    if not rows:
        print(r.stderr[-2000:])
    return rows


def main():
    extra = dict(a.split("=", 1) for a in sys.argv[1:] if "=" in a)
    if open(os.path.join(NOISE, "built")).read().strip() != "2" if os.path.exists(os.path.join(NOISE, "built")) else True:
        build()
    exp = {}
    for l in open(os.path.join(HERE, "phrases.tsv"), encoding="utf-8"):
        if l.strip():
            k, said, want = l.rstrip("\n").split("\t"); exp[k] = (said, want)
    print("settings:", " ".join(f"{k}={v}" for k, v in extra.items()) or "(defaults)")
    total = {"ok": 0, "n": 0}
    # The app learns the user's level from the commands it runs, and leaves sentences far quieter
    # than that (FAR_DB, 14 dB) alone: here the user's level is the clean clips' median.
    user = [None]
    def far(r):
        return not os.environ.get("NOISETEST_NO_FAR") and user[0] is not None and len(r) > 7 and float(r[7]) < user[0] - 14
    conds = os.environ.get("NOISETEST_ONLY", "clean,fan,kbd,talk").split(",")
    for cond in [c for c in ("clean", "fan", "kbd", "talk") if c in conds]:
        d = os.path.join(NOISE, cond)
        files = sorted(os.path.join(d, f) for f in os.listdir(d))
        by = {}
        for row in run(files, extra):
            f = os.path.basename(row[0].split("#")[0])
            by.setdefault(f, []).append(row)
        ok = asked = 0
        for f in sorted(os.path.basename(x) for x in files):
            said, want = exp[f.rsplit("_", 1)[0]]
            rows = [r for r in by.get(f, []) if len(r) > 2 and r[2] != "-" and not far(r)]
            heard = ["OTHER" if r[2].startswith(("Other(", "WakeOnly")) else r[2].strip().rstrip(".") for r in rows]
            # Right when the command is heard and nothing else is (a second sentence would run too).
            good = any(h in want.split("|") for h in heard) and all(h in want.split("|") or h == "OTHER" for h in heard)
            unsure = any(len(r) > 5 and r[5].strip() == "true" for r in rows)
            ok += good
            if not good:
                asked += unsure
                if "-v" in sys.argv:
                    print(f"  {cond}/{f:<26} said {said!r:<36} heard {[r[1] for r in rows]}{' (asks)' if unsure else ''}")
        if cond == "clean":
            lv = sorted(float(r[7]) for rs in by.values() for r in rs if len(r) > 7)
            user[0] = lv[len(lv) // 2] if lv else None
            print(f"  user level {user[0]} dB")
        total["ok"] += ok; total["n"] += len(files)
        print(f"{cond:<6} {ok}/{len(files)} heard right, {asked} more asked first")
    d = os.path.join(NOISE, "only")
    files = sorted(os.path.join(d, f) for f in os.listdir(d))
    rows = run(files, extra)
    cut = words = cmds = 0
    for f in files:
        mine = [r for r in rows if r[0].split("#")[0] == f and "#" in r[0]]
        said = [r for r in mine if r[1] != "(no speech)" and not far(r)]
        # A command the app would act on: heard as a command, and not an unsure guess.
        act = [r for r in said if not r[2].startswith(("Other(", "WakeOnly")) and r[2] != "-" and not (len(r) > 5 and r[5].strip() == "true" and float(r[4]) < 0.45)]
        cut += len(mine); words += len(said); cmds += len(act)
        print(f"noise  {os.path.basename(f):<14} {len(mine):>2} sentences cut, {len(said):>2} with words, {len(act)} commands" + (f": {[r[1] for r in act]}" if act else "") + (f"  {[r[1] for r in said]}" if "-v" in sys.argv and said else ""))
    print(f"TOTAL  commands heard right {total['ok']}/{total['n']}; noise alone: {cut} sentences, {words} with words, {cmds} commands")


if __name__ == "__main__":
    main()
