//! Speech recognition in a child process.
//!
//! The desktop app runs the listener as `<its own exe> --voice-worker ...` and reads it over a
//! pipe. Keeping CUDA out of the window's process matters: the NVIDIA OpenGL driver grows without
//! bound (about 1.5 MB a second while people talk) when CUDA work runs next to a GL context. It
//! also keeps a crash in the speech stack from taking the window down, and the window's own memory
//! small.
//!
//! The protocol is one line per message, fields separated by tabs (text escaped):
//! - child to parent: `R mic model gpu neural` once ready, `E message` if it cannot start,
//!   `S level speech thinking dead lost` about 30 times a second, `P text` when the live caption
//!   changes, `T kind heard text conf check alt latency_ms whisper_ms audio_ms unsure speakers` per sentence.
//! - parent to child: `M1` / `M0` (mute on / off). The child exits when its input closes.

use crate::echo::Speakers;
use crate::{Check, Heard, ListenOptions, Listener, Transcript, VadConfig, WakeMode};
use anyhow::{anyhow, bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The argument that makes an app executable run as the voice worker.
pub const FLAG: &str = "--voice-worker";

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "")
}

fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn b(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

fn to_args(o: &ListenOptions) -> Vec<String> {
    let mut a = vec![FLAG.to_string()];
    let mut kv = |k: &str, v: String| a.push(format!("{k}={v}"));
    kv("model", o.model.display().to_string());
    if let Some(p) = &o.vad_model {
        kv("vad_model", p.display().to_string());
    }
    if let Some(m) = &o.mic {
        kv("mic", m.clone());
    }
    kv("gpu", b(o.gpu).into());
    kv("silence_ms", o.vad.silence_ms.to_string());
    kv("margin_db", o.vad.margin_db.to_string());
    kv("max_ms", o.vad.max_ms.to_string());
    kv("min_ms", o.vad.min_ms.to_string());
    kv("threshold", o.vad.threshold.to_string());
    kv("mode", if o.mode == WakeMode::WakeWord { "wake" } else { "always" }.into());
    kv("vocabulary", o.vocabulary.clone());
    kv("verify_below", o.verify_below.to_string());
    kv("live_captions", b(o.live_captions).into());
    kv("language", o.language.clone());
    a
}

fn from_args(args: &[String]) -> Result<ListenOptions> {
    let mut o = ListenOptions::new(PathBuf::new());
    let mut vad = VadConfig::default();
    for a in args {
        let Some((k, v)) = a.split_once('=') else { continue };
        let f = |v: &str| v.parse::<f32>().with_context(|| format!("{k}={v}"));
        let u = |v: &str| v.parse::<u32>().with_context(|| format!("{k}={v}"));
        match k {
            "model" => o.model = PathBuf::from(v),
            "vad_model" => o.vad_model = Some(PathBuf::from(v)),
            "mic" => o.mic = Some(v.to_string()),
            "gpu" => o.gpu = v == "1",
            "silence_ms" => vad.silence_ms = u(v)?,
            "margin_db" => vad.margin_db = f(v)?,
            "max_ms" => vad.max_ms = u(v)?,
            "min_ms" => vad.min_ms = u(v)?,
            "threshold" => vad.threshold = f(v)?,
            "mode" => o.mode = if v == "wake" { WakeMode::WakeWord } else { WakeMode::Always },
            "vocabulary" => o.vocabulary = v.to_string(),
            "verify_below" => o.verify_below = f(v)?,
            "live_captions" => o.live_captions = v == "1",
            "language" => o.language = v.to_string(),
            _ => {}
        }
    }
    if o.model.as_os_str().is_empty() {
        bail!("no model given");
    }
    o.vad = vad;
    Ok(o)
}

/// Run as the worker (the process's whole life). `args` are the arguments after the flag.
pub fn serve(args: &[String]) -> ! {
    let out = std::io::stdout();
    let say = |line: String| -> bool {
        let mut o = out.lock();
        o.write_all(line.as_bytes()).and_then(|_| o.write_all(b"\n")).and_then(|_| o.flush()).is_ok()
    };
    let mute = Arc::new(AtomicBool::new(false));
    let listener = match from_args(args).and_then(|o| Listener::start(o, mute.clone())) {
        Ok(l) => l,
        Err(e) => {
            say(format!("E\t{}", esc(&format!("{e:#}"))));
            std::process::exit(1);
        }
    };
    say(format!("R\t{}\t{}\t{}\t{}", esc(&listener.mic), esc(&listener.model), b(listener.gpu), b(listener.neural)));
    // Commands from the app; when the app goes away (pipe closed), so do we.
    {
        let mute = mute.clone();
        let hold = listener.hold.clone();
        let context = listener.context.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                match line.as_deref() {
                    Ok(l) if l.starts_with("C\t") => *context.lock().unwrap() = unesc(&l[2..]),
                    Ok("M1") => mute.store(true, Ordering::SeqCst),
                    Ok("M0") => mute.store(false, Ordering::SeqCst),
                    Ok("H1") => hold.store(true, Ordering::SeqCst),
                    Ok("H0") => hold.store(false, Ordering::SeqCst),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            std::process::exit(0);
        });
    }
    let mut partial = String::new();
    loop {
        let l = &listener;
        let ok = say(format!(
            "S\t{}\t{}\t{}\t{}\t{}",
            l.level.load(Ordering::Relaxed),
            b(l.speech.load(Ordering::Relaxed)),
            b(l.thinking.load(Ordering::Relaxed)),
            b(l.dead.load(Ordering::Relaxed)),
            b(l.lost.load(Ordering::Relaxed))
        ));
        if !ok {
            std::process::exit(0);
        }
        let p = l.partial.lock().unwrap().clone();
        if p != partial {
            partial = p;
            say(format!("P\t{}", esc(&partial)));
        }
        while let Ok(t) = l.rx.recv_timeout(Duration::from_millis(33)) {
            let (kind, heard) = match &t.heard {
                Heard::Command(c) => ("C", c.as_str()),
                Heard::WakeOnly => ("W", ""),
                Heard::Other(o) => ("O", o.as_str()),
            };
            let (check, alt) = match &t.check {
                Check::Sure => ("S", None),
                Check::Confirmed => ("C", None),
                Check::Unsure { alt } => ("U", alt.as_deref()),
            };
            say(format!(
                "T\t{kind}\t{}\t{}\t{}\t{check}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.1}",
                esc(heard),
                esc(&t.text),
                t.conf,
                if alt.is_some() { "1" } else { "0" },
                esc(alt.unwrap_or("")),
                t.latency.as_millis(),
                t.whisper.as_millis(),
                t.audio_ms,
                esc(&t.unsure.join(" ")),
                match t.speakers {
                    Speakers::Quiet => "Q",
                    Speakers::Playing => "P",
                    Speakers::Only => "O",
                },
                t.level_db
            ));
        }
    }
}

/// The app's side of a worker: killed (and reaped) when the listener is dropped.
pub(crate) struct Worker {
    child: Child,
    stop: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_transcript(f: &[&str]) -> Option<Transcript> {
    // kind heard text conf check has_alt alt latency whisper audio
    if f.len() < 10 {
        return None;
    }
    let heard = match f[0] {
        "C" => Heard::Command(unesc(f[1])),
        "W" => Heard::WakeOnly,
        _ => Heard::Other(unesc(f[1])),
    };
    let check = match f[4] {
        "S" => Check::Sure,
        "C" => Check::Confirmed,
        _ => Check::Unsure { alt: (f[5] == "1").then(|| unesc(f[6])) },
    };
    Some(Transcript {
        text: unesc(f[2]),
        heard,
        conf: f[3].parse().ok()?,
        check,
        latency: Duration::from_millis(f[7].parse().ok()?),
        whisper: Duration::from_millis(f[8].parse().ok()?),
        audio_ms: f[9].parse().ok()?,
        unsure: f.get(10).map(|u| unesc(u).split(' ').filter(|w| !w.is_empty()).map(String::from).collect()).unwrap_or_default(),
        speakers: match f.get(11) {
            Some(&"P") => Speakers::Playing,
            Some(&"O") => Speakers::Only,
            _ => Speakers::Quiet,
        },
        level_db: f.get(12).and_then(|v| v.parse().ok()).unwrap_or(-90.0),
    })
}

impl Listener {
    /// Start the listener in a child process (`exe` must call [`serve`] when given [`FLAG`]).
    /// Blocks until the models are loaded. If the worker dies later, `crashed` is set.
    pub fn start_worker(exe: &Path, opts: ListenOptions, mute: Arc<AtomicBool>) -> Result<Listener> {
        let mut cmd = Command::new(exe);
        cmd.args(to_args(&opts)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().with_context(|| format!("starting the voice process ({})", exe.display()))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no pipe to the voice process"))?;
        let mut lines = BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no pipe from the voice process"))?).lines();
        let stop = Arc::new(AtomicBool::new(false));
        let mut worker = Worker { child, stop: stop.clone() };
        // Wait for "ready" (model loading takes a few seconds).
        let (mic, model, gpu, neural) = loop {
            let Some(Ok(line)) = lines.next() else {
                let code = worker.child.wait().ok().and_then(|s| s.code());
                bail!("the voice process stopped while starting (exit code {code:?})");
            };
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "R" if f.len() >= 5 => break (unesc(f[1]), unesc(f[2]), f[3] == "1", f[4] == "1"),
                "E" => bail!("{}", unesc(f.get(1).copied().unwrap_or("the voice process failed"))),
                _ => {}
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let lost = Arc::new(AtomicBool::new(false));
        let crashed = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new((-90.0f32).to_bits()));
        let speech = Arc::new(AtomicBool::new(false));
        let dead = Arc::new(AtomicBool::new(false));
        let thinking = Arc::new(AtomicBool::new(false));
        let partial = Arc::new(Mutex::new(String::new()));
        {
            let (lost, crashed, level, speech, dead, thinking, partial, stop) =
                (lost.clone(), crashed.clone(), level.clone(), speech.clone(), dead.clone(), thinking.clone(), partial.clone(), stop.clone());
            std::thread::Builder::new().name("bj-voice-pipe".into()).spawn(move || {
                for line in lines {
                    let Ok(line) = line else { break };
                    let f: Vec<&str> = line.split('\t').collect();
                    match f[0] {
                        "S" if f.len() >= 6 => {
                            if let Ok(v) = f[1].parse() {
                                level.store(v, Ordering::Relaxed);
                            }
                            speech.store(f[2] == "1", Ordering::Relaxed);
                            thinking.store(f[3] == "1", Ordering::Relaxed);
                            dead.store(f[4] == "1", Ordering::Relaxed);
                            if f[5] == "1" {
                                lost.store(true, Ordering::SeqCst);
                            }
                        }
                        "P" => *partial.lock().unwrap() = unesc(f.get(1).copied().unwrap_or("")),
                        "T" => {
                            if let Some(t) = parse_transcript(&f[1..]) {
                                if tx.send(t).is_err() {
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !stop.load(Ordering::SeqCst) {
                    eprintln!("[voice] the voice process stopped unexpectedly");
                    crashed.store(true, Ordering::SeqCst);
                }
            })?;
        }
        // Forward mute, push-to-talk and context changes.
        let hold = Arc::new(AtomicBool::new(false));
        let context: Arc<Mutex<String>> = Default::default();
        {
            let (mute, hold, stop, context) = (mute.clone(), hold.clone(), stop.clone(), context.clone());
            let mut stdin: ChildStdin = stdin;
            std::thread::Builder::new().name("bj-voice-mute".into()).spawn(move || {
                let (mut sent, mut sent_hold) = (None, false);
                let mut sent_ctx = String::new();
                while !stop.load(Ordering::SeqCst) {
                    let c = context.lock().unwrap().clone();
                    if c != sent_ctx {
                        if stdin.write_all(format!("C\t{}\n", esc(&c)).as_bytes()).and_then(|_| stdin.flush()).is_err() {
                            break;
                        }
                        sent_ctx = c;
                    }
                    let m = mute.load(Ordering::SeqCst);
                    if sent != Some(m) {
                        if stdin.write_all(if m { b"M1\n" } else { b"M0\n" }).and_then(|_| stdin.flush()).is_err() {
                            break;
                        }
                        sent = Some(m);
                    }
                    let h = hold.load(Ordering::SeqCst);
                    if h != sent_hold {
                        if stdin.write_all(if h { b"H1\n" } else { b"H0\n" }).and_then(|_| stdin.flush()).is_err() {
                            break;
                        }
                        sent_hold = h;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })?;
        }
        Ok(Listener {
            rx,
            lost,
            crashed,
            mute,
            mic,
            level,
            speech,
            dead,
            neural,
            model,
            gpu,
            thinking,
            partial,
            hold,
            context,
            _stream: None,
            _play: None,
            _worker: Some(worker),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_round_trips() {
        for s in ["plain", "tab\there", "line\nbreak", "back\\slash\\t", ""] {
            assert_eq!(unesc(&esc(s)), s.replace('\r', ""));
        }
    }

    #[test]
    fn options_round_trip() {
        let mut o = ListenOptions::new(PathBuf::from("C:/m/ggml model.bin"));
        o.vad_model = Some(PathBuf::from("C:/m/vad.bin"));
        o.mic = Some("Mic (USB)".into());
        o.vad.silence_ms = 450;
        o.mode = WakeMode::WakeWord;
        o.vocabulary = "Figma, Spotify".into();
        o.verify_below = 0.75;
        o.live_captions = true;
        let args = to_args(&o);
        let p = from_args(&args[1..]).unwrap();
        assert_eq!(p.model, o.model);
        assert_eq!(p.vad_model, o.vad_model);
        assert_eq!(p.mic, o.mic);
        assert_eq!(p.vad.silence_ms, 450);
        assert_eq!(p.mode, WakeMode::WakeWord);
        assert_eq!(p.vocabulary, o.vocabulary);
        assert_eq!(p.verify_below, 0.75);
        assert!(p.live_captions);
    }

    #[test]
    fn transcripts_round_trip() {
        let line = "T\tC\topen spotify\tOpen Spotify.\t0.91\tU\t1\topen spotty\t420\t180\t1500";
        let f: Vec<&str> = line.split('\t').collect();
        let t = parse_transcript(&f[1..]).unwrap();
        assert_eq!(t.heard, Heard::Command("open spotify".into()));
        assert_eq!(t.text, "Open Spotify.");
        assert_eq!(t.check, Check::Unsure { alt: Some("open spotty".into()) });
        assert_eq!(t.audio_ms, 1500);
    }
}
