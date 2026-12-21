//! `bj listen`: hands-free voice control.
//!
//! Always listening on the microphone; acts on sentences that sound like a command (or, with --wake, only those that start with the wake word
//! ("Bungee, open Spotify")). Saying just "Bungee" opens a 6 s window for the next sentence.
//! While a task runs, "stop" (with or without the wake word) aborts it like Esc. Risky steps are
//! read aloud and need a spoken "yes". Speech recognition is local (Whisper); only the planner
//! call for non-trivial tasks goes to the model API, as with typed commands.

use anyhow::{anyhow, Result};
use bj_brain::Planner;
use bj_exec::Outcome;
use bj_platform::Platform;
use bj_voice::{Heard, ListenOptions, Listener, Transcript, WakeMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct ListenArgs {
    pub model: Option<String>,
    pub mic: Option<String>,
    pub file: Option<String>,
    pub dry: bool,
    pub quiet_voice: bool,
    /// No wake word: any sentence that sounds like a command.
    pub always: bool,
    pub cpu: bool,
}

const STOP: &[&str] = &["stop", "stop stop", "stop it", "cancel", "abort", "halt", "stop that", "stop now"];
const YES: &[&str] = &["yes", "yeah", "yep", "yes please", "do it", "go ahead", "confirm", "confirmed", "yes do it", "sure", "okay do it", "ok do it"];
const NO: &[&str] = &["no", "nope", "don't", "do not", "cancel", "stop", "no thanks", "never mind", "nevermind"];

fn simple(s: &str) -> String {
    let t: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '\'' || c == ' ' { c } else { ' ' }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.strip_prefix("bungee ").or_else(|| t.strip_prefix("bungie ")).unwrap_or(&t).to_string()
}

/// Replies: drawn on the screen and echoed to the console (spoken too only with --speak).
struct Voice {
    spk: bj_voice::tts::Speaker,
}

impl Voice {
    fn new(mute: Arc<AtomicBool>, enabled: bool) -> Voice {
        Voice { spk: bj_voice::tts::Speaker::new(mute, enabled) }
    }
    fn say(&self, text: &str) {
        eprintln!("  bungee: {text}");
        bj_platform::overlay::note(text, bj_platform::overlay::read_ms(text));
        self.spk.say(text);
    }
}

fn chime() {
    // A short tone so you know you were heard (does not block).
    #[cfg(windows)]
    std::thread::spawn(|| unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::Beep(1046, 60);
    });
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        let _ = std::process::Command::new("/usr/bin/afplay")
            .args(["-v", "0.35", "/System/Library/Sounds/Tink.aiff"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

fn kill_request() {
    bj_platform::kill::request();
}

fn task_running() -> bool {
    bj_platform::kill::armed()
}

/// Speakable version of a Safety Gate reason.
fn speakable(reason: &str) -> String {
    let r = reason.replace(['"', '\u{201c}', '\u{201d}'], "");
    let r = r.split(" (").next().unwrap_or(&r).to_string();
    if r.len() > 160 { format!("{}...", &r[..r.char_indices().take_while(|(i, _)| *i < 157).last().map(|(i, c)| i + c.len_utf8()).unwrap_or(0)]) } else { r }
}

pub fn run(p: &mut dyn Platform, args: ListenArgs) -> Result<()> {
    let root = crate::repo_root();
    let model = bj_voice::find_model(args.model.as_deref(), &root)?;
    if let Some(f) = &args.file {
        return run_file(p, &model, f, args.dry, !args.cpu && bj_voice::GPU_BUILD, if args.always { WakeMode::Always } else { WakeMode::WakeWord });
    }
    let t0 = Instant::now();
    let mut lo = ListenOptions::new(model.clone());
    lo.vad_model = bj_voice::find_vad(&root);
    lo.mic = args.mic.clone();
    lo.gpu = !args.cpu && bj_voice::GPU_BUILD;
    lo.mode = if args.always { WakeMode::Always } else { WakeMode::WakeWord };
    let listener = Listener::start(lo, Arc::new(AtomicBool::new(false)))?;
    let planner: Option<Arc<dyn Planner>> = bj_brain::planner_from_env().ok();
    if let Some(pl) = &planner {
        // Keep the TLS connection to the planner warm so the first call does not pay for it.
        let pl = pl.clone();
        std::thread::spawn(move || loop {
            pl.warm();
            std::thread::sleep(Duration::from_secs(45));
        });
    }
    let voice = Voice::new(listener.mute.clone(), !args.quiet_voice);
    eprintln!(
        "bungeejump is listening (mic: {}, model: {}, ready in {:.1} s{}).\nSay \"Bungee, <command>\". Say \"stop\" during a task to abort. Ctrl+C quits.",
        listener.mic,
        model.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
        t0.elapsed().as_secs_f64(),
        if planner.is_none() { "; no API key: simple commands only" } else { "" }
    );

    // Forwarder: aborts a running task on "stop"; passes everything else to the main loop.
    let awaiting = Arc::new(AtomicBool::new(false));
    let busy = Arc::new(AtomicBool::new(false));
    let (mtx, mrx) = std::sync::mpsc::channel::<Transcript>();
    {
        let (awaiting, busy) = (awaiting.clone(), busy.clone());
        let rx = listener.rx;
        std::thread::spawn(move || {
            for t in rx {
                let s = simple(&t.text);
                if task_running() && STOP.contains(&s.as_str()) {
                    kill_request();
                    eprintln!("  you: \"{}\" -> stopping", t.text);
                    continue;
                }
                if busy.load(Ordering::SeqCst) && !awaiting.load(Ordering::SeqCst) {
                    if matches!(t.heard, Heard::Command(_)) {
                        eprintln!("  (busy, ignored: \"{}\")", t.text);
                    }
                    continue;
                }
                if mtx.send(t).is_err() {
                    break;
                }
            }
        });
    }
    let mrx = Arc::new(Mutex::new(mrx));
    let mut follow_until: Option<Instant> = None;
    let mut pending_question: Option<String> = None;
    loop {
        let t = match mrx.lock().unwrap().recv() {
            Ok(t) => t,
            Err(_) => return Err(anyhow!("microphone stopped")),
        };
        let open = follow_until.is_some_and(|u| Instant::now() < u);
        let cmd = match &t.heard {
            Heard::Command(c) => c.clone(),
            Heard::WakeOnly => {
                chime();
                eprintln!("  you: \"{}\" -> listening...", t.text);
                follow_until = Some(Instant::now() + Duration::from_secs(6));
                continue;
            }
            Heard::Other(s) if open => s.clone(),
            Heard::Other(_) => {
                if std::env::var("BJ_VOICE_DEBUG").is_ok() {
                    eprintln!("  (ignored, not a command: \"{}\")", t.text);
                }
                continue;
            }
        };
        follow_until = None;
        chime();
        // A follow-up answer to the planner's question becomes part of the request.
        let intent = match pending_question.take() {
            Some(prev) if !matches!(t.heard, Heard::Command(_)) || open => format!("{prev} ({cmd})"),
            _ => cmd,
        };
        eprintln!(
            "  you: \"{}\"  [speech end -> text {:.0} ms, whisper {:.0} ms for {:.1} s audio]",
            t.text, t.latency.as_secs_f64() * 1e3, t.whisper.as_secs_f64() * 1e3, t.audio_ms as f64 / 1000.0
        );
        let t_submit = Instant::now() - t.latency;
        busy.store(true, Ordering::SeqCst);
        let out = execute(p, &intent, t_submit, planner.clone(), &voice, mrx.clone(), awaiting.clone());
        busy.store(false, Ordering::SeqCst);
        let ms = t_submit.elapsed().as_secs_f64() * 1e3;
        match out {
            Ok(Outcome::Done) => eprintln!("  DONE {ms:.0} ms after you stopped talking"),
            Ok(Outcome::Killed) => voice.say("Stopped."),
            Ok(Outcome::Asked(q)) => {
                voice.say(&q);
                pending_question = Some(intent.clone());
                follow_until = Some(Instant::now() + Duration::from_secs(10));
            }
            Ok(Outcome::Failed(r)) => {
                eprintln!("  FAILED: {r}");
                voice.say(if r.contains("declined") { "Okay, I didn't do it." } else { "Sorry, that didn't work." });
            }
            Err(e) => {
                eprintln!("  error: {e:#}");
                voice.say("Sorry, something went wrong.");
            }
        }
        // Drop anything heard while we were busy (it was already shown as ignored).
        while mrx.lock().unwrap().try_recv().is_ok() {}
    }
}

fn execute(
    p: &mut dyn Platform,
    intent: &str,
    t_submit: Instant,
    planner: Option<Arc<dyn Planner>>,
    voice: &Voice,
    mrx: Arc<Mutex<Receiver<Transcript>>>,
    awaiting: Arc<AtomicBool>,
) -> Result<Outcome> {
    // Spoken confirmation: the question is read aloud and the next sentence answers it.
    let spk = voice.spk.clone();
    let confirm: bj_exec::ConfirmFn = Box::new(move |reason: &str| {
        let q = format!("Should I {}? Say yes or no.", speakable(reason));
        eprintln!("  bungee: {q}");
        bj_platform::overlay::note(&q, 12_000);
        spk.say(&q);
        awaiting.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(12);
        let rx = mrx.lock().unwrap();
        let answer = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(t) => {
                    let s = simple(&t.text);
                    eprintln!("  you: \"{}\"", t.text);
                    if YES.contains(&s.as_str()) {
                        break true;
                    }
                    if NO.contains(&s.as_str()) || s.starts_with("no ") {
                        break false;
                    }
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break false,
            }
        };
        awaiting.store(false, Ordering::SeqCst);
        eprintln!("  -> {}", if answer { "approved" } else { "not approved" });
        answer
    });
    let (out, _route) = bj_exec::run_command(p, intent, t_submit, planner, confirm, None, bj_exec::Options::default())?;
    if matches!(&out, Outcome::Failed(r) if r.contains("no API key")) {
        voice.say("I can only do simple commands without an API key.");
    }
    Ok(out)
}

/// Transcribe a WAV file and (unless --dry) run what it says, for testing without a microphone.
fn run_file(p: &mut dyn Platform, model: &std::path::Path, file: &str, dry: bool, gpu: bool, mode: WakeMode) -> Result<()> {
    let t_load = Instant::now();
    let mut tr = bj_voice::Transcriber::load(model, gpu)?;
    if let Ok(v) = std::env::var("BJ_VOICE_VOCAB") {
        tr.prompt = format!("{} {}", bj_voice::DEFAULT_PROMPT, v.trim());
    }
    // Tests: the screen context the app would give (see bj_gui's hearing context).
    if let Ok(c) = std::env::var("BJ_VOICE_CONTEXT") {
        tr.prompt = bj_voice::with_context(&tr.prompt, &c);
    }
    let load_ms = t_load.elapsed().as_secs_f64() * 1e3;
    let _ = tr.transcribe(&vec![0.0; bj_voice::RATE], false);
    // Several files (comma-separated) share one model load: a quick regression run.
    let files: Vec<&str> = file.split(',').map(str::trim).filter(|f| !f.is_empty()).collect();
    // Tests: stream each file through the live speech detector (noise filter, Silero, level
    // gate) as if it came from the microphone, and hear every sentence it cuts out.
    if std::env::var_os("BJ_VOICE_SEGMENT").is_some() {
        let root = model.parent().and_then(|d| d.parent()).unwrap_or(std::path::Path::new("."));
        let vad_path = bj_voice::find_vad(root);
        let front = std::env::var("BJ_VOICE_FRONT").unwrap_or_default();
        for f in files {
            let audio = bj_voice::read_wav(std::path::Path::new(f))?;
            let vad = vad_path.as_deref().and_then(|p| bj_voice::Vad::load(p).ok());
            let mut seg = bj_voice::Segmenter::new(bj_voice::VadConfig::default(), vad);
            let mut utts = Vec::new();
            for c in audio.chunks(512).chain(std::iter::once(&vec![0.0f32; bj_voice::RATE][..])) {
                utts.extend(seg.push(c));
            }
            if utts.is_empty() {
                println!("{f}\t(no speech)\t-\t0");
            }
            for (k, u) in utts.into_iter().enumerate() {
                let t0 = Instant::now();
                let got = bj_voice::recognize(&mut tr, &u.audio, 0.80)?;
                let ms = t0.elapsed().as_secs_f64() * 1e3;
                match got {
                    None => println!("{f}#{k}\t(no speech)\t-\t{ms:.0}"),
                    Some((r, check)) => {
                        let heard = match bj_voice::classify(&r.text, mode) {
                            Heard::Command(c) => bj_voice::fix_heard(&c, &front),
                            h => format!("{h:?}"),
                        };
                        println!("{f}#{k}\t{}\t{heard}\t{ms:.0}\t{:.2}\t{}\t{}\t{:.1}", r.text, r.conf, matches!(check, bj_voice::Check::Unsure { .. }), r.unsure.join(" "), u.level_db);
                    }
                }
            }
        }
        return Ok(());
    }
    if files.len() > 1 {
        for f in files {
            let audio = bj_voice::read_wav(std::path::Path::new(f))?;
            let t0 = Instant::now();
            let got = bj_voice::recognize(&mut tr, &audio, 0.80)?;
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            let front = std::env::var("BJ_VOICE_FRONT").unwrap_or_default();
            match got {
                None => println!("{f}\t(no speech)\t-\t{ms:.0}"),
                Some((r, check)) => {
                    let heard = match bj_voice::classify(&r.text, mode) {
                        Heard::Command(c) => bj_voice::fix_heard(&c, &front),
                        h => format!("{h:?}"),
                    };
                    println!("{f}\t{}\t{heard}\t{ms:.0}\t{:.2}\t{}\t{}", r.text, r.conf, matches!(check, bj_voice::Check::Unsure { .. }), r.unsure.join(" "));
                }
            }
        }
        return Ok(());
    }
    let audio = bj_voice::read_wav(std::path::Path::new(file))?;
    let t0 = Instant::now();
    let Some((r, check)) = bj_voice::recognize(&mut tr, &audio, 0.80)? else {
        println!("text: (no speech)\nwhisper: {:.0} ms", t0.elapsed().as_secs_f64() * 1e3);
        return Ok(());
    };
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let text = r.text.clone();
    let heard = bj_voice::classify(&text, mode);
    println!("text: {text:?}\nheard: {heard:?}\nunsure words: {:?}\nconfidence: {:.2} (lowest word {:.2}), check: {check:?}\nwhisper: {ms:.0} ms for {:.1} s audio (model load {load_ms:.0} ms, {}, no-speech p {:.2})", r.unsure, r.conf, r.min_p, audio.len() as f64 / bj_voice::RATE as f64, if gpu { "GPU" } else { "CPU" }, r.no_speech);
    if dry {
        return Ok(());
    }
    if let Heard::Command(cmd) = heard {
        let voice = Voice::new(Arc::new(AtomicBool::new(false)), false);
        let (_tx, rx) = std::sync::mpsc::channel();
        let planner = bj_brain::planner_from_env().ok();
        let out = execute(p, &cmd, Instant::now(), planner, &voice, Arc::new(Mutex::new(rx)), Arc::new(AtomicBool::new(false)))?;
        println!("outcome: {out:?}");
    }
    Ok(())
}
