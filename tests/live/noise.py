"""Room noise for the voice tests: brown noise at about 12 dB below the speech, with a short lead-in."""
import wave, os, random, math, struct

def add(src, dst, snr_db=12, seed=7):
    random.seed(seed)
    os.makedirs(dst, exist_ok=True)
    for f in sorted(os.listdir(src)):
        w = wave.open(os.path.join(src, f)); sr = w.getframerate(); ch = w.getnchannels()
        raw = w.readframes(w.getnframes()); w.close()
        x = list(struct.unpack('<%dh' % (len(raw) // 2), raw))
        if ch == 2: x = x[::2]
        rms = math.sqrt(sum(v * v for v in x) / len(x)) or 1
        lead = int(sr * 0.4); b = 0.0; noise = []
        for _ in range(len(x) + lead * 2):
            b = 0.98 * b + random.gauss(0, 1); noise.append(b)
        k = rms / (10 ** (snr_db / 20)) / math.sqrt(sum(v * v for v in noise) / len(noise))
        out = [max(-32768, min(32767, int((x[i - lead] if lead <= i < lead + len(x) else 0) + noise[i] * k))) for i in range(len(noise))]
        o = wave.open(os.path.join(dst, f), 'wb'); o.setnchannels(1); o.setsampwidth(2); o.setframerate(sr)
        o.writeframes(struct.pack('<%dh' % len(out), *out)); o.close()
