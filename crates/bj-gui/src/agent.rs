//! Background workers for the app:
//! - the agent thread owns the platform (UI Automation, input, kill hook) and runs requests;
//! - the voice thread owns the microphone + Whisper and turns speech into requests.
//! They talk to the window through `Event`s and shared state.

use bj_brain::Planner;
use bj_exec::{Mode, Outcome};
use bj_platform::{Platform, WindowInfo};
use bj_voice::{Check, Heard, ListenOptions, Listener, VadConfig, WakeMode};
use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Voice,
    Typed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verify {
    /// Ask "did you say ...?" only when the recognizer is unsure.
    Smart,
    /// Always ask before acting on speech.
    Always,
    /// Never ask.
    Never,
}

pub struct Job {
    pub id: u64,
    pub intent: String,
    /// When the user finished asking (end of speech, or Enter).
    pub t_submit: Instant,
    /// Ask "did you say ...?" first; the other reading, if any.
    pub verify: Option<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeardKind {
    Command,
    Wake,
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AskKind {
    /// "Did you say ...?"
    Verify,
    /// A risky step needs the user's OK.
    Risky,
}

#[derive(Debug, Clone)]
pub enum Event {
    AgentReady { planner: Option<String>, error: Option<String> },
    VoiceReady { mic: String, model: String, gpu: bool, neural: bool },
    VoiceError(String),
    /// A sentence was recognised.
    Heard { text: String, kind: HeardKind },
    /// A voice request was queued (typed ones are added by the window itself).
    VoiceJob { id: u64, intent: String, heard_ms: u32 },
    Started { id: u64 },
    /// The step being carried out now ("click “Send” button").
    Step { id: u64, text: String },
    Finished { id: u64, outcome: String, ok: bool, route: &'static str, ms: u32 },
    Ask { kind: AskKind, text: String },
    AskDone,
    Info(String),
    /// A request finished: token usage may have changed.
    UsageChanged,
}

/// How requests are carried out (changeable in Settings).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunCfg {
    pub mode: Mode,
    pub background: bool,
    pub show_targets: bool,
    pub verify: Verify,
}

/// State shared by the window, the agent and the voice thread.
pub struct Shared {
    pub busy: AtomicBool,
    pub paused: AtomicBool,
    pub speak: AtomicBool,
    /// Set while a question is open; the window's buttons or a spoken yes/no answer it.
    pub pending: Mutex<Option<Sender<bool>>>,
    pub mute: Arc<AtomicBool>,
    pub next_id: AtomicU64,
    pub ctx: egui::Context,
    pub events: Sender<Event>,
    pub speaker: bj_voice::tts::Speaker,
    pub run: Mutex<RunCfg>,
    /// Set by the hotkey: treat the next sentence as a command (like saying the wake word).
    pub wake_now: AtomicBool,
    /// The AI planner in use (swapped live when the provider changes in the app).
    pub planner: Mutex<Option<Arc<dyn Planner>>>,
}

impl Shared {
    pub fn send(&self, e: Event) {
        let _ = self.events.send(e);
        self.ctx.request_repaint();
    }
    pub fn say(&self, text: &str) {
        if self.speak.load(Ordering::Relaxed) {
            self.speaker.say(text);
        }
    }
    pub fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
    /// Answer an open question. Returns false if none was open.
    pub fn answer(&self, yes: bool) -> bool {
        if let Some(tx) = self.pending.lock().unwrap().take() {
            let _ = tx.send(yes);
            true
        } else {
            false
        }
    }
    /// Use this provider from now on (`None`: the `.env` settings). Builds the planner on a
    /// background thread and reports the result as `AgentReady`.
    pub fn set_provider(self: &Arc<Self>, cfg: Option<bj_brain::providers::ProviderConfig>) {
        let sh = self.clone();
        std::thread::spawn(move || {
            let built = match &cfg {
                Some(c) if !c.provider.is_empty() => bj_brain::providers::planner_from_config(c),
                _ => bj_brain::planner_from_env(),
            };
            let (name, error) = match built {
                Ok(pl) => {
                    let name = pl.name();
                    *sh.planner.lock().unwrap() = Some(pl);
                    (Some(name), None)
                }
                Err(e) => {
                    *sh.planner.lock().unwrap() = None;
                    (None, Some(format!("{e:#}")))
                }
            };
            sh.send(Event::AgentReady { planner: name, error });
        });
    }

    pub fn asking(&self) -> bool {
        self.pending.lock().unwrap().is_some()
    }

    /// Put a yes/no question to the user (window buttons or voice) and wait for the answer.
    fn ask(&self, kind: AskKind, text: &str, spoken: &str, wait: Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.pending.lock().unwrap() = Some(tx);
        hold_takeover(true);
        self.send(Event::Ask { kind, text: text.to_string() });
        self.say(spoken);
        let yes = rx.recv_timeout(wait).unwrap_or(false);
        self.pending.lock().unwrap().take();
        hold_takeover(false);
        self.send(Event::AskDone);
        yes
    }
}

pub fn stop_current() {
    bj_platform::kill::request();
}

pub fn set_takeover(on: bool) {
    bj_platform::kill::set_takeover(on);
}

fn hold_takeover(on: bool) {
    bj_platform::kill::hold(on);
}

fn kill_reason() -> &'static str {
    bj_platform::kill::reason()
}

fn task_running() -> bool {
    bj_platform::kill::armed()
}

fn platform() -> anyhow::Result<Box<dyn Platform>> {
    bj_platform::native()
}

/// The window the request is about: the foreground one, unless that is bungeejump itself, in
/// which case the window that was in front before it.
fn target_window(p: &mut dyn Platform) -> Option<WindowInfo> {
    let me = std::process::id();
    let fg = p.target_window().ok()?;
    if fg.pid != me {
        return None; // the executor uses the foreground window itself
    }
    p.windows().ok()?.into_iter().find(|w| w.pid != me && !w.title.is_empty())
}

fn speakable(reason: &str) -> String {
    let r = reason.replace(['"', '\u{201c}', '\u{201d}'], "");
    let r = r.split(" (").next().unwrap_or(&r).split('\n').next().unwrap_or("").to_string();
    r.chars().take(160).collect()
}

pub fn spawn_agent(shared: Arc<Shared>, jobs: Receiver<Job>) {
    std::thread::Builder::new()
        .name("bj-agent".into())
        .spawn(move || {
            let mut p = match platform() {
                Ok(p) => p,
                Err(e) => {
                    shared.send(Event::Info(format!("Cannot control this PC: {e:#}")));
                    return;
                }
            };
            // Keep the planner's connection warm so the first call does not pay for it (whichever
            // planner is current: the app can switch providers at any time).
            let sh = shared.clone();
            std::thread::spawn(move || loop {
                let pl = sh.planner.lock().unwrap().clone();
                if let Some(pl) = pl {
                    pl.warm();
                }
                std::thread::sleep(Duration::from_secs(45));
            });
            for job in jobs {
                let planner: Option<Arc<dyn Planner>> = shared.planner.lock().unwrap().clone();
                shared.busy.store(true, Ordering::SeqCst);
                shared.send(Event::Started { id: job.id });
                // Double-check what was heard before acting on it.
                if let Some(alt) = &job.verify {
                    let text = match alt {
                        Some(a) => format!("Did you say “{}”? (or “{}”)", job.intent, a.trim_end_matches('.')),
                        None => format!("Did you say “{}”?", job.intent),
                    };
                    let ok = shared.ask(AskKind::Verify, &text, &format!("Did you say: {}?", job.intent), Duration::from_secs(10));
                    if !ok {
                        shared.busy.store(false, Ordering::SeqCst);
                        shared.send(Event::Finished { id: job.id, outcome: "Cancelled: not what you said".into(), ok: false, route: "", ms: 0 });
                        continue;
                    }
                }
                let sh = shared.clone();
                let confirm: bj_exec::ConfirmFn = Box::new(move |reason: &str| {
                    sh.ask(AskKind::Risky, &format!("OK to {reason}?"), &format!("Should I {}? Say yes or no.", speakable(reason)), Duration::from_secs(20))
                });
                let cfg = *shared.run.lock().unwrap();
                let sh = shared.clone();
                let id = job.id;
                let opts = bj_exec::Options {
                    mode: cfg.mode,
                    background: cfg.background,
                    show_targets: cfg.show_targets,
                    on_step: Some(Arc::new(move |t: String| sh.send(Event::Step { id, text: t }))),
                    ..Default::default()
                };
                let target = target_window(p.as_mut());
                let mut res = bj_exec::run_command(p.as_mut(), &job.intent, job.t_submit, planner.clone(), confirm, target.clone(), opts.clone());
                // "open jim" -> "Did you mean “Gmail”?" -> yes -> open Gmail.
                if let Ok((Outcome::Asked(q), _)) = &res {
                    if let Some(name) = q.strip_prefix("Did you mean “").and_then(|r| r.strip_suffix("”?")) {
                        let name = name.to_string();
                        let yes = shared.ask(AskKind::Verify, q, &format!("Did you mean {name}?"), Duration::from_secs(10));
                        if yes {
                            let sh = shared.clone();
                            let confirm: bj_exec::ConfirmFn = Box::new(move |reason: &str| {
                                sh.ask(AskKind::Risky, &format!("OK to {reason}?"), &format!("Should I {}? Say yes or no.", speakable(reason)), Duration::from_secs(20))
                            });
                            let intent = format!("open {name}");
                            shared.send(Event::Step { id, text: intent.clone() });
                            res = bj_exec::run_command(p.as_mut(), &intent, Instant::now(), planner.clone(), confirm, target, opts);
                        } else {
                            res = Ok((Outcome::Failed("not what you meant".into()), "simple"));
                        }
                    }
                }
                let ms = job.t_submit.elapsed().as_millis() as u32;
                let (outcome, ok, route) = match res {
                    Ok((Outcome::Done, r)) => ("Done".to_string(), true, r),
                    Ok((Outcome::Killed, r)) => {
                        let why = match kill_reason() {
                            "takeover" => "Stopped: you used the mouse or keyboard",
                            "esc" => "Stopped (Esc)",
                            _ => "Stopped",
                        };
                        shared.say("Stopped.");
                        (why.to_string(), false, r)
                    }
                    Ok((Outcome::Asked(q), r)) => {
                        shared.say(&q);
                        (format!("Question: {q}"), false, r)
                    }
                    Ok((Outcome::Failed(why), r)) => {
                        shared.say(if why.contains("declined") { "Okay, I didn't do it." } else { "Sorry, that didn't work." });
                        (format!("Not done: {why}"), false, r)
                    }
                    Err(e) => {
                        shared.say("Sorry, something went wrong.");
                        (format!("Error: {e:#}"), false, "ai")
                    }
                };
                shared.busy.store(false, Ordering::SeqCst);
                shared.send(Event::Finished { id: job.id, outcome, ok, route, ms });
                shared.send(Event::UsageChanged);
            }
        })
        .expect("spawn agent");
}

/// "Stop" in English and a few Indian and European languages, as Whisper tends to write them.
const STOP: &[&str] = &[
    "stop", "stop stop", "stop it", "cancel", "abort", "halt", "stop that", "stop now", "stop please", "please stop", "wait stop",
    "ruko", "ruk", "ruk jao", "rukho", "bas", "bas karo", "band karo", "stop karo", "aapu", "aagu", "nillu", "niruthu", "nirutthu",
    "para", "alto", "arrete", "arrête", "stopp", "basta", "fermati",
];
const YES: &[&str] = &[
    "yes", "yeah", "yep", "yes please", "do it", "go ahead", "confirm", "confirmed", "yes do it", "sure", "okay do it", "ok do it",
    "correct", "right", "that's right", "thats right", "yes that's right", "exactly", "haan", "han", "ha", "haa", "ji", "haan ji", "avunu", "aama", "okay", "ok",
];
const NO: &[&str] = &["no", "nope", "don't", "do not", "cancel", "stop", "no thanks", "never mind", "nevermind", "wrong", "nahi", "nahin", "na", "kaadu", "illa", "no no"];

fn simple(s: &str) -> String {
    let t = bj_voice::norm(s);
    let t = t.trim_end_matches('.').to_string();
    for w in ["hey bungee ", "hey bungie ", "bungee ", "bungie "] {
        if let Some(r) = t.strip_prefix(w) {
            return r.to_string();
        }
    }
    t
}

/// Live microphone readings for the window.
#[derive(Default)]
pub struct Meter {
    pub level: AtomicU32,
    pub speech: AtomicBool,
    pub thinking: AtomicBool,
    pub dead: AtomicBool,
    /// Live caption of the sentence being spoken.
    pub partial: Mutex<String>,
}

impl Meter {
    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

pub struct VoiceConfig {
    pub model: std::path::PathBuf,
    pub vad_model: Option<std::path::PathBuf>,
    pub mic: Option<String>,
    pub silence_ms: u32,
    pub wake: WakeMode,
    pub live_captions: bool,
}

/// Start the voice thread. Set `stop` to end it (to restart with new settings).
pub fn spawn_voice(shared: Arc<Shared>, jobs: Sender<Job>, cfg: VoiceConfig, meter: Arc<Meter>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("bj-voice".into())
        .spawn(move || {
            let mut lo = ListenOptions::new(cfg.model.clone());
            lo.vad_model = cfg.vad_model.clone();
            lo.mic = cfg.mic.clone();
            lo.vad = VadConfig { silence_ms: cfg.silence_ms, ..VadConfig::default() };
            lo.mode = cfg.wake;
            lo.verify_below = 0.75;
            lo.live_captions = cfg.live_captions && bj_voice::GPU_BUILD;
            let mut follow_until: Option<Instant> = None;
            // Set after the microphone went away: keep trying to get it back.
            let mut reconnecting = false;
            // On Windows speech recognition runs in a child process (see bj_voice::worker): the
            // NVIDIA OpenGL driver leaks when CUDA shares its process, and a crash there must not
            // take the window down. BJ_VOICE_INPROC=1 keeps it in this process.
            let worker_exe = if cfg!(windows) && std::env::var_os("BJ_VOICE_INPROC").is_none() { std::env::current_exe().ok() } else { None };
            let mut crashes: Vec<Instant> = vec![];
            'mic: while !stop.load(Ordering::SeqCst) {
            // The cpal stream must stay on the thread that opened it.
            let started = match &worker_exe {
                Some(exe) => Listener::start_worker(exe, lo.clone(), shared.mute.clone()),
                None => Listener::start(lo.clone(), shared.mute.clone()),
            };
            let listener = match started {
                Ok(l) => l,
                Err(e) if reconnecting => {
                    let _ = e;
                    std::thread::sleep(Duration::from_secs(3));
                    continue 'mic;
                }
                Err(e) => {
                    shared.send(Event::VoiceError(format!("{e:#}")));
                    return;
                }
            };
            if std::mem::take(&mut reconnecting) {
                shared.send(Event::Info("Microphone is back.".into()));
            }
            eprintln!("[voice] ready: {} on {}, {} ({})", listener.model, if listener.gpu { "GPU" } else { "CPU" }, if worker_exe.is_some() { "own process" } else { "in process" }, listener.mic);
            shared.send(Event::VoiceReady { mic: listener.mic.clone(), model: listener.model.clone(), gpu: listener.gpu, neural: listener.neural });
            while !stop.load(Ordering::SeqCst) {
                if listener.crashed.load(Ordering::SeqCst) {
                    drop(listener);
                    crashes.retain(|t| t.elapsed() < Duration::from_secs(300));
                    crashes.push(Instant::now());
                    if crashes.len() >= 3 {
                        shared.send(Event::VoiceError("Speech recognition keeps stopping. See the log (Settings > About) and restart bungeejump.".into()));
                        return;
                    }
                    shared.send(Event::Info("Voice stopped unexpectedly. Restarting it…".into()));
                    std::thread::sleep(Duration::from_secs(1));
                    continue 'mic;
                }
                if listener.lost.load(Ordering::SeqCst) {
                    shared.send(Event::Info("The microphone went away (unplugged?). Waiting for it to come back…".into()));
                    reconnecting = true;
                    drop(listener);
                    std::thread::sleep(Duration::from_secs(2));
                    continue 'mic;
                }
                meter.level.store(listener.level.load(Ordering::Relaxed), Ordering::Relaxed);
                // The window sleeps when nothing moves: wake it the moment one of these flips.
                let flags = [(&meter.speech, &listener.speech), (&meter.thinking, &listener.thinking), (&meter.dead, &listener.dead)];
                let mut flipped = false;
                for (m, l) in flags {
                    let v = l.load(Ordering::Relaxed);
                    flipped |= m.swap(v, Ordering::Relaxed) != v;
                }
                if flipped {
                    shared.ctx.request_repaint();
                }
                {
                    let p = listener.partial.lock().unwrap().clone();
                    let mut m = meter.partial.lock().unwrap();
                    if *m != p {
                        *m = p;
                        shared.ctx.request_repaint();
                    }
                }
                let t = match listener.rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(t) => t,
                    Err(RecvTimeoutError::Timeout) => continue,
                    // A stopped voice process is handled at the top of the loop.
                    Err(RecvTimeoutError::Disconnected) if listener.crashed.load(Ordering::SeqCst) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                // For the log: the kind of sentence and its timing, never the words.
                let kind = match &t.heard {
                    bj_voice::Heard::Command(_) => "command",
                    bj_voice::Heard::WakeOnly => "wake word",
                    bj_voice::Heard::Other(_) => "not for us",
                };
                eprintln!("[voice] sentence: {kind}, {} words, sure {:.2}, ready {} ms after speech", t.text.split_whitespace().count(), t.conf, t.latency.as_millis());
                let s = simple(&t.text);
                // 1. "stop" aborts a running task, even while paused.
                if task_running() && (STOP.contains(&s.as_str()) || s.starts_with("stop ")) {
                    stop_current();
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    continue;
                }
                // 2. An open question takes a plain yes/no ("no, I said open Spotify" corrects it).
                if shared.asking() {
                    if YES.contains(&s.as_str()) || s.starts_with("yes ") {
                        shared.answer(true);
                    } else if NO.contains(&s.as_str()) || s.starts_with("no ") {
                        shared.answer(false);
                        let rest = s.strip_prefix("no ").unwrap_or("").trim_start_matches("i said ").trim_start_matches("i meant ");
                        if let Some(cmd) = bj_voice::looks_like_command(rest) {
                            let id = shared.id();
                            shared.send(Event::VoiceJob { id, intent: cmd.clone(), heard_ms: t.latency.as_millis() as u32 });
                            let _ = jobs.send(Job { id, intent: cmd, t_submit: Instant::now(), verify: None });
                        }
                    }
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    continue;
                }
                if shared.paused.load(Ordering::SeqCst) {
                    continue;
                }
                if shared.wake_now.swap(false, Ordering::SeqCst) {
                    follow_until = Some(Instant::now() + Duration::from_secs(8));
                }
                let open = follow_until.is_some_and(|u| Instant::now() < u);
                let cmd = match &t.heard {
                    Heard::Command(c) => c.clone(),
                    Heard::WakeOnly => {
                        beep();
                        follow_until = Some(Instant::now() + Duration::from_secs(6));
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Wake });
                        continue;
                    }
                    Heard::Other(o) if open => o.clone(),
                    Heard::Other(_) => {
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Ignored });
                        continue;
                    }
                };
                follow_until = None;
                shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                if shared.busy.load(Ordering::SeqCst) {
                    shared.send(Event::Info(format!("Busy, ignored: “{cmd}”")));
                    continue;
                }
                let policy = shared.run.lock().unwrap().verify;
                let verify = match (policy, &t.check) {
                    (Verify::Never, _) => None,
                    (_, Check::Unsure { alt }) => Some(alt.clone()),
                    (Verify::Always, _) => Some(None),
                    (Verify::Smart, _) => None,
                };
                beep();
                let id = shared.id();
                shared.send(Event::VoiceJob { id, intent: cmd.clone(), heard_ms: t.latency.as_millis() as u32 });
                let _ = jobs.send(Job { id, intent: cmd, t_submit: Instant::now() - t.latency, verify });
            }
            break;
            }
        })
        .expect("spawn voice");
}

pub fn beep() {
    #[cfg(windows)]
    std::thread::spawn(|| unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::Beep(1046, 50);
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

/// One press of the global hotkey: resume listening if paused, otherwise "listen now" (the next
/// sentence is taken as a command even without the wake word); pressed again while listening
/// for a command, it pauses.
fn on_hotkey(shared: &Shared, last: &mut Instant) {
    let again = last.elapsed() < Duration::from_secs(8);
    *last = Instant::now();
    if shared.paused.swap(false, Ordering::SeqCst) {
        beep();
        shared.send(Event::Info("Listening".into()));
    } else if again {
        shared.paused.store(true, Ordering::SeqCst);
        shared.wake_now.store(false, Ordering::SeqCst);
        *last = Instant::now() - Duration::from_secs(60);
        shared.send(Event::Info("Paused".into()));
    } else {
        beep();
        shared.wake_now.store(true, Ordering::SeqCst);
        shared.send(Event::Heard { text: "(hotkey)".into(), kind: HeardKind::Wake });
    }
}

/// Global hotkey: Ctrl+Alt+Space on Windows, Control+Option+Space on macOS (see [`on_hotkey`]).
pub fn spawn_hotkey(shared: Arc<Shared>) {
    #[cfg(windows)]
    std::thread::Builder::new()
        .name("bj-hotkey".into())
        .spawn(move || unsafe {
            use windows::Win32::UI::Input::KeyboardAndMouse::*;
            use windows::Win32::UI::WindowsAndMessaging::*;
            if RegisterHotKey(None, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32).is_err() {
                shared.send(Event::Info("Ctrl+Alt+Space is taken by another app; the hotkey is off.".into()));
                return;
            }
            let mut msg = MSG::default();
            let mut last = Instant::now() - Duration::from_secs(60);
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message != WM_HOTKEY {
                    continue;
                }
                on_hotkey(&shared, &mut last);
            }
        })
        .expect("spawn hotkey");
    #[cfg(target_os = "macos")]
    std::thread::Builder::new()
        .name("bj-hotkey".into())
        .spawn(move || {
            // Delivered by the kill-switch event tap (it needs Accessibility; until then it retries).
            let (tx, rx) = std::sync::mpsc::channel();
            bj_platform::kill::on_hotkey(tx);
            let mut last = Instant::now() - Duration::from_secs(60);
            for () in rx {
                on_hotkey(&shared, &mut last);
            }
        })
        .expect("spawn hotkey");
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = shared;
}
