"""Speak phrases.tsv with Windows voices (Indian, British English), clean and with room noise; run
them through bj's speech recognition + command detection; compare with the expected command.
usage: python tests/live/voicetest.py      (needs the models in models/ and a release bj.exe)"""
import os, sys, subprocess
import tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WORK = os.path.join(tempfile.gettempdir(), "bj-live")
os.makedirs(WORK, exist_ok=True)
BJ = os.environ.get("BJ_EXE") or os.path.join(ROOT, "target", "release", "bj.exe")
exp = {}
for l in open(os.path.join(HERE, 'phrases.tsv'), encoding='utf-8'):
    if not l.strip(): continue
    k, said, want = l.rstrip('\n').split('\t'); exp[k] = (said, want)
total = fails = asked = 0
import noise
if not os.path.isdir(os.path.join(WORK, 'wav')) or len(os.listdir(os.path.join(WORK, 'wav'))) < len(exp):
    os.makedirs(os.path.join(WORK, 'wav'), exist_ok=True)
    subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "synth.ps1"),
                    "-Tsv", os.path.join(HERE, "phrases.tsv"), "-OutDir", os.path.join(WORK, "wav")], check=True)
    noise.add(os.path.join(WORK, 'wav'), os.path.join(WORK, 'wavn'))
for d in sys.argv[1:] or ['wav', 'wavn']:
    files = sorted(os.path.join(WORK, d, f) for f in os.listdir(os.path.join(WORK, d)))
    env = dict(os.environ, BJ_VOICE_VOCAB="Open Figma, Chrome, Paint, ChatGPT, Claude, Gmail.", BJ_VOICE_FRONT="ChatGPT",
               LOCALAPPDATA=os.path.join(WORK, 'vloc'), ANTHROPIC_API_KEY="")
    r = subprocess.run([BJ, "listen", "--always", "--dry", "--file", ",".join(files)], capture_output=True, text=True, env=env, cwd=ROOT, timeout=900)
    rows = [l.split('\t') for l in r.stdout.splitlines() if '\t' in l]
    if not rows: print(r.stderr[-2000:])
    for row in rows:
        f = os.path.basename(row[0]); key = f.rsplit('_', 1)[0]
        said, want = exp[key]
        heard = row[2] if len(row) > 2 else ''
        got = 'OTHER' if heard.startswith('Other(') else heard.strip().rstrip('.')
        ok = got in want.split('|')
        unsure = len(row) > 5 and row[5].strip() == 'true'
        total += 1
        if not ok and unsure:
            asked += 1
            print(f"ASK  {d}/{f:<26} said {said!r:<38} heard {row[1]!r} -> unsure, the app asks before acting")
            continue
        fails += not ok
        if not ok:
            print(f"FAIL {d}/{f:<26} said {said!r:<38} heard {row[1]!r:<40} -> {got!r} (want {want!r}) conf {row[4] if len(row)>4 else ''}")
print(f"=== {total-fails-asked}/{total} right, {asked} asked first (unsure), {fails} wrong")
