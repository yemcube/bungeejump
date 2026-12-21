//! Background workers for the app:
//! - the agent thread owns the platform (UI Automation, input, kill hook) and runs requests;
//! - the voice thread owns the microphone + Whisper and turns speech into requests.
//! They talk to the window through `Event`s and shared state.

use crate::diary;
use bj_brain::Planner;
use serde_json::json;
use bj_exec::{Mode, Outcome};
use bj_platform::{Platform, WindowInfo};
use bj_voice::{Check, Heard, ListenOptions, Listener, VadConfig, WakeMode};
use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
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
    /// The user said the last request went wrong ("that's wrong").
    Flagged { id: u64 },
    /// What a request is doing ("Thinking…", "Using what I know: …").
    Status { id: u64, text: String },
    /// The stages of a longer request, and the one it is on.
    Plan { id: u64, stages: Vec<String> },
    At { id: u64, n: usize },
}

/// How requests are carried out (changeable in Settings).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunCfg {
    pub mode: Mode,
    pub background: bool,
    pub show_targets: bool,
    pub verify: Verify,
    /// Glow along the screen's edges while a task runs.
    pub aura: bool,
}

/// What the talk key is doing.
pub const TALK_IDLE: u8 = 0;
/// Held down: listening until it is let go.
pub const TALK_HOLD: u8 = 1;
/// Double-pressed: listening to everything until it is double-pressed again.
pub const TALK_FREE: u8 = 2;

/// The last press of the talk key: when it went down and (once let go) up.
#[derive(Debug, Clone, Copy)]
pub struct TalkSpan {
    pub down: Instant,
    pub up: Option<Instant>,
}

/// bungeejump asked the user something ("What should it say?") and listens for the answer
/// without the wake word.
#[derive(Debug, Clone)]
pub struct FollowUp {
    pub intent: String,
    pub question: String,
    pub until: Instant,
}

/// Did speech from `start` to `end` happen while the talk key was held (or hands-free was on)?
pub fn keyed(talk: u8, span: Option<TalkSpan>, start: Instant, end: Instant) -> bool {
    if talk == TALK_FREE {
        return true;
    }
    let slack = Duration::from_millis(350);
    match span {
        Some(TalkSpan { down, up: None }) => end + slack >= down,
        Some(TalkSpan { down, up: Some(up) }) => end + slack >= down && start <= up + slack,
        None => false,
    }
}

/// Hands-free mode hears everything: act only on what was clearly said to the computer. A
/// command needs a fair score when the two readings disagreed; other sentences ("first
/// profile") need a good, agreed reading of a few words, and not a question to someone else.
/// While the speakers play (a video talking), both need more.
pub fn hands_free_takes(heard: &Heard, text: &str, conf: f32, unsure: bool, playing: bool) -> bool {
    let words = bj_voice::norm(text).split(' ').filter(|w| !w.is_empty()).count();
    let (cmd_min, other_min) = if playing { (0.6, 0.7) } else { (0.45, 0.55) };
    match heard {
        Heard::Command(_) | Heard::WakeOnly => !(unsure && conf < cmd_min),
        Heard::Other(_) => !unsure && conf >= other_min && (2..=16).contains(&words) && !text.trim_end().ends_with('?'),
    }
}

/// Whether a spoken answer to an open question ("What should it say?") was clearly said. Room
/// noise read as one odd word ("Tupagun.") or half a sentence must not become the answer: the
/// question stays open for a clear one (or a typed one).
pub fn answer_clear(text: &str, conf: f32, unsure: bool, playing: bool) -> bool {
    let words = bj_voice::norm(text).split(' ').filter(|w| !w.is_empty()).count();
    let min = if playing { 0.7 } else { 0.6 };
    if words == 0 || unsure && conf < 0.75 {
        return false;
    }
    if words == 1 {
        return conf >= min + 0.1;
    }
    conf >= min
}

/// How long an open question waits for a spoken or typed answer.
pub const FOLLOW_SECS: u64 = 30;

impl FollowUp {
    /// The request to run with the user's answer.
    pub fn with_answer(&self, answer: &str) -> String {
        format!("{}\nYou asked: “{}” The user answered: “{}”", self.intent, self.question, answer.trim())
    }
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
    pub run: Mutex<RunCfg>,
    /// Set by the hotkey: treat the next sentence as a command (like saying the wake word).
    pub wake_now: AtomicBool,
    /// The AI planner in use (swapped live when the provider changes in the app).
    pub planner: Mutex<Option<Arc<dyn Planner>>>,
    /// TALK_IDLE, TALK_HOLD or TALK_FREE.
    pub talk: AtomicU8,
    pub talk_span: Mutex<Option<TalkSpan>>,
    /// Only act on speech while the talk key is used (no wake word, no always-on commands).
    pub key_only: AtomicBool,
    /// A key picked in Settings ("press a key"), for the window to collect.
    pub captured: Mutex<Option<u32>>,
    pub follow: Mutex<Option<FollowUp>>,
    /// The last finished request (id, what was asked), for "that's wrong".
    pub last_done: Mutex<Option<(u64, String)>>,
    /// After "that's wrong": the next sentence says what went wrong (request id, until).
    pub note_for: Mutex<Option<(u64, Instant)>>,
    /// Push-to-talk flag of the running listener (set while the talk key is held).
    pub ptt: Mutex<Option<Arc<AtomicBool>>>,
    /// Requests with a lower id were queued before the last pause: they are dropped, not run.
    pub cancel_below: AtomicU64,
    /// What the user said while a task runs, for the planner ("no, the other one").
    pub steer: Mutex<Vec<String>>,
    /// The last app window the user had in front (never bungeejump's own): what "close it" means
    /// while bungeejump's window or a card has the focus.
    pub front: Mutex<Option<WindowInfo>>,
    /// Voice requests queued or running (id, words, when): a repeat of one is not queued twice.
    pub active: Mutex<Vec<(u64, String, Instant)>>,
}

impl Shared {
    pub fn send(&self, e: Event) {
        let _ = self.events.send(e);
        self.ctx.request_repaint();
    }
    /// Talk back to the user: the text is drawn on the screen (never spoken), long enough to read.
    pub fn say(&self, text: &str) {
        let t = text.trim();
        if !t.is_empty() {
            bj_platform::overlay::note(t, bj_platform::overlay::read_ms(t));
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

    /// The open follow-up question, if it has not timed out.
    pub fn follow_up(&self) -> Option<FollowUp> {
        let mut f = self.follow.lock().unwrap();
        if f.as_ref().is_some_and(|f| Instant::now() >= f.until) {
            *f = None;
        }
        f.clone()
    }

    /// Was the talk key in use while this speech was spoken (`start`..`end`)?
    /// Pause (or resume) listening. Paused means nothing at all: the microphone is muted, the
    /// task that is running stops, queued voice requests are dropped and an open question is
    /// answered "no". Only Resume (button, hotkey, double-press of the talk key) brings it back.
    pub fn set_paused(&self, p: bool) {
        if self.paused.swap(p, Ordering::SeqCst) == p {
            return;
        }
        self.mute.store(p, Ordering::SeqCst);
        if p {
            self.cancel_below.store(self.next_id.load(Ordering::SeqCst), Ordering::SeqCst);
            self.wake_now.store(false, Ordering::SeqCst);
            self.follow.lock().unwrap().take();
            self.note_for.lock().unwrap().take();
            if let Some(h) = self.ptt.lock().unwrap().as_ref() {
                h.store(false, Ordering::SeqCst);
            }
            if self.asking() {
                self.answer(false);
            }
            if task_running() {
                stop_current();
            }
        }
        diary::write("pause", json!({ "paused": p }));
        self.send(Event::Info(if p { "Paused · I won't hear or do anything until you resume".into() } else { "Listening".to_string() }));
        self.ctx.request_repaint();
    }

    pub fn hands_free(&self) -> bool {
        self.talk.load(Ordering::SeqCst) == TALK_FREE
    }

    /// Hands-free: every sentence is a command (no wake word, no key). Turning it on resumes.
    pub fn set_hands_free(&self, on: bool) {
        if self.hands_free() == on {
            if on {
                self.set_paused(false);
            }
            return;
        }
        self.talk.store(if on { TALK_FREE } else { TALK_IDLE }, Ordering::SeqCst);
        diary::write("talk", json!({ "what": if on { "hands-free on" } else { "hands-free off" } }));
        if on {
            if self.paused.load(Ordering::SeqCst) {
                self.set_paused(false);
            }
            self.send(Event::Info("Hands-free on · everything you say is a command".into()));
        } else {
            self.send(Event::Info("Hands-free off".into()));
        }
        self.ctx.request_repaint();
    }

    pub fn keyed(&self, start: Instant, end: Instant) -> bool {
        keyed(self.talk.load(Ordering::SeqCst), *self.talk_span.lock().unwrap(), start, end)
    }

    /// Put a yes/no question to the user and wait for the answer: drawn on the screen with Yes and
    /// No buttons (also in the window), answered by a click or by saying yes or no.
    fn ask(&self, kind: AskKind, text: &str, wait: Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.pending.lock().unwrap() = Some(tx);
        hold_takeover(true);
        self.send(Event::Ask { kind, text: text.to_string() });
        bj_platform::overlay::ask(text);
        diary::write("ask", json!({ "kind": format!("{kind:?}"), "text": text }));
        let got = rx.recv_timeout(wait);
        diary::write("answer", json!({ "yes": got.as_ref().ok(), "timed_out": got.is_err() }));
        let yes = got.unwrap_or(false);
        self.pending.lock().unwrap().take();
        bj_platform::overlay::note_hide();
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

/// What speech recognition reads with each sentence, besides its spelling hints: the window in
/// front, the words on it (buttons, links, tabs, list items) and the last requests. A word that
/// fits the moment ("Drafts" in a mail app, a profile name in a profile picker) then comes out
/// right. Rebuilt when speech starts (the sentence takes longer than the look) and when the window
/// in front changes. Stays on this PC: it goes to the local speech model only.
fn spawn_hearing_context(shared: Arc<Shared>, meter: Arc<Meter>, out: Arc<Mutex<String>>, stop: Arc<AtomicBool>) {
    if std::env::var_os("BJ_VOICE_NO_CONTEXT").is_some() {
        return;
    }
    let _ = std::thread::Builder::new().name("bj-hear-context".into()).spawn(move || {
        let Ok(mut p) = platform() else { return };
        let mut was_speech = false;
        let mut last: Option<(isize, String)> = None;
        let mut built_at = Instant::now() - Duration::from_secs(60);
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(30));
            let speech = meter.speech.load(Ordering::Relaxed);
            let starts = speech && !was_speech;
            was_speech = speech;
            let front = shared.front.lock().unwrap().clone();
            let key = front.as_ref().map(|w| (w.handle, w.title.clone()));
            let moved = key != last && built_at.elapsed() > Duration::from_millis(1500);
            if !(starts || moved) {
                continue;
            }
            last = key;
            built_at = Instant::now();
            let said = bj_exec::recent::intents(2);
            let c = hearing_context(p.as_mut(), front.as_ref(), &said);
            *out.lock().unwrap() = c;
        }
    });
}

/// "Window: Inbox - Gmail. On screen: Compose, Inbox, Drafts, Sent. Said before: open gmail."
pub fn hearing_context(p: &mut dyn Platform, front: Option<&WindowInfo>, said: &[String]) -> String {
    let mut parts = vec![];
    if let Some(w) = front {
        let title = w.title.rsplit_once(" - ").map(|(a, b)| if b.contains("Chrome") || b.contains("Edge") || b.contains("Firefox") || b.contains("Brave") { a } else { w.title.as_str() }).unwrap_or(&w.title);
        if let Some(t) = bj_voice::context_item(title) {
            parts.push(format!("Window: {t}."));
        }
        if let Ok(snap) = p.snapshot(w) {
            const ROLES: &[&str] = &["button", "hyperlink", "tabitem", "listitem", "menuitem", "treeitem", "combobox", "checkbox", "radiobutton", "dataitem", "splitbutton", "edit"];
            const SKIP: &[&str] = &["minimize", "minimise", "maximize", "maximise", "restore", "close", "back", "forward", "refresh", "reload"];
            let mut seen = std::collections::HashSet::new();
            let mut words = vec![];
            for n in &snap.nodes {
                if n.offscreen || n.is_password || !ROLES.contains(&n.role.as_str()) {
                    continue;
                }
                let name = n.name.trim();
                let len = name.chars().count();
                if !(2..=32).contains(&len) || name.contains('@') || SKIP.contains(&name.to_lowercase().as_str()) {
                    continue;
                }
                let Some(name) = bj_voice::context_item(name) else { continue };
                if seen.insert(name.to_lowercase()) {
                    words.push(name);
                }
                if words.len() >= 30 {
                    break;
                }
            }
            if !words.is_empty() {
                parts.push(format!("On screen: {}.", words.join(", ")));
            }
        }
    }
    let said: Vec<String> = said.iter().filter_map(|s| bj_voice::context_item(s)).collect();
    if !said.is_empty() {
        parts.push(format!("Said before: {}.", said.join(". ")));
    }
    parts.join(" ")
}

/// The window the request is about: the one in front, unless that is bungeejump itself (its
/// window or a card), in which case the app window the user had in front before it.
fn target_window(p: &mut dyn Platform, shared: &Shared) -> Option<WindowInfo> {
    let me = std::process::id();
    let fg = p.foreground_window().ok()?;
    if fg.pid != me {
        return None; // the executor uses the window in front itself (skipping the taskbar and consoles)
    }
    let wins = p.windows().ok()?;
    let last = shared.front.lock().unwrap().clone();
    if let Some(w) = last.and_then(|l| wins.iter().find(|w| w.handle == l.handle).cloned()) {
        return Some(w);
    }
    wins.into_iter().find(|w| w.pid != me && !w.title.is_empty())
}

/// Keep `Shared::front` up to date: the app window the user has in front, ignoring bungeejump's
/// own windows, the taskbar, the desktop and consoles.
pub fn spawn_front_tracker(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("bj-front".into())
        .spawn(move || {
            let Ok(mut p) = platform() else { return };
            let me = std::process::id();
            loop {
                if let (Ok(fg), Ok(t)) = (p.foreground_window(), p.target_window()) {
                    // target_window() is the foreground itself only when that is a real app window.
                    if fg.handle == t.handle && fg.pid != me {
                        let mut f = shared.front.lock().unwrap();
                        if f.as_ref().map(|x| (x.handle, &x.title)) != Some((fg.handle, &fg.title)) {
                            *f = Some(fg);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        })
        .expect("spawn front tracker");
}

/// Two requests say the same thing ("align the status bar to the top" twice, the second with
/// "here"): same words once fillers are left out.
pub fn same_request(a: &str, b: &str) -> bool {
    const FILL: &[&str] = &["the", "a", "an", "to", "in", "on", "of", "for", "here", "now", "please", "it", "this", "that", "again", "just", "and", "there"];
    let words = |s: &str| -> std::collections::BTreeSet<String> {
        bj_voice::norm(s).split(' ').filter(|w| !w.is_empty() && !FILL.contains(w)).map(String::from).collect()
    };
    let (x, y) = (words(a), words(b));
    if x.is_empty() || y.is_empty() {
        return false;
    }
    let inter = x.intersection(&y).count() as f32;
    let union = x.union(&y).count() as f32;
    inter / union >= 0.75
}

/// A failure reason as one readable sentence (no error chains, ids or quotes of raw steps).
fn plain_reason(why: &str) -> String {
    let w = why.split(": caused by").next().unwrap_or(why);
    let w = w.split("\n").next().unwrap_or(w).trim();
    let mut out: String = w.chars().take(220).collect();
    if w.chars().count() > 220 {
        out.push('…');
    }
    out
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
                if job.id < shared.cancel_below.load(Ordering::SeqCst) {
                    shared.active.lock().unwrap().retain(|(i, _, _)| *i != job.id);
                    let why = if shared.paused.load(Ordering::SeqCst) { "paused" } else { "stopped" };
                    diary::write("dropped", json!({ "id": job.id, "why": why }));
                    shared.send(Event::Finished { id: job.id, outcome: format!("Cancelled: {why}"), ok: false, route: "", ms: 0 });
                    continue;
                }
                diary::write("run", json!({ "id": job.id, "intent": job.intent, "verify_first": job.verify.is_some() }));
                // A new request: an open question from the last one is over, and so is its note.
                shared.follow.lock().unwrap().take();
                bj_platform::overlay::note_hide();
                shared.steer.lock().unwrap().clear();
                let planner: Option<Arc<dyn Planner>> = shared.planner.lock().unwrap().clone();
                shared.busy.store(true, Ordering::SeqCst);
                shared.send(Event::Started { id: job.id });
                // Double-check what was heard before acting on it.
                if let Some(alt) = &job.verify {
                    let text = match alt {
                        Some(a) => format!("Did you say “{}”? (or “{}”)", job.intent, a.trim_end_matches('.')),
                        None => format!("Did you say “{}”?", job.intent),
                    };
                    let ok = shared.ask(AskKind::Verify, &text, Duration::from_secs(10));
                    if !ok {
                        shared.active.lock().unwrap().retain(|(i, _, _)| *i != job.id);
                        shared.busy.store(false, Ordering::SeqCst);
                        shared.send(Event::Finished { id: job.id, outcome: "Cancelled: not what you said".into(), ok: false, route: "", ms: 0 });
                        continue;
                    }
                }
                let sh = shared.clone();
                let confirm: bj_exec::ConfirmFn = Box::new(move |reason: &str| {
                    sh.ask(AskKind::Risky, &format!("Should I {}?", speakable(reason)), Duration::from_secs(20))
                });
                let cfg = *shared.run.lock().unwrap();
                let sh = shared.clone();
                let id = job.id;
                let opts = bj_exec::Options {
                    mode: cfg.mode,
                    background: cfg.background,
                    show_targets: cfg.show_targets,
                    on_step: Some(Arc::new(move |t: String| sh.send(Event::Step { id, text: t }))),
                    steer: Some({
                        let sh = shared.clone();
                        Arc::new(move || std::mem::take(&mut *sh.steer.lock().unwrap()))
                    }),
                    on_event: Some({
                        let sh = shared.clone();
                        Arc::new(move |e: bj_exec::RunEvent| match e {
                            bj_exec::RunEvent::Status(text) => sh.send(Event::Status { id, text }),
                            bj_exec::RunEvent::Plan(stages) => {
                                diary::write("plan", json!({ "id": id, "stages": stages }));
                                sh.send(Event::Plan { id, stages })
                            }
                            bj_exec::RunEvent::At(n) => sh.send(Event::At { id, n }),
                            bj_exec::RunEvent::Learned(f) => {
                                diary::write("learned", json!({ "id": id, "fact": f }));
                                let t = format!("Got it, I'll remember: {}", f.trim_start_matches("The user's ").trim_start_matches("The user "));
                                sh.say(&t);
                                sh.send(Event::Info(t));
                            }
                            bj_exec::RunEvent::Say(t) => {
                                sh.say(&t);
                                sh.send(Event::Info(t));
                            }
                        })
                    }),
                    ..Default::default()
                };
                let target = target_window(p.as_mut(), &shared);
                let aura = cfg.aura && cfg.mode == Mode::Act;
                if aura {
                    bj_platform::overlay::working(true);
                }
                let mut res = bj_exec::run_command(p.as_mut(), &job.intent, job.t_submit, planner.clone(), confirm, target.clone(), opts.clone());
                // "open jim" -> "Did you mean “Gmail”?" -> yes -> open Gmail.
                if let Ok((Outcome::Asked(q), _)) = &res {
                    if let Some(name) = q.strip_prefix("Did you mean “").and_then(|r| r.strip_suffix("”?")) {
                        let name = name.to_string();
                        let yes = shared.ask(AskKind::Verify, q, Duration::from_secs(10));
                        if yes {
                            let sh = shared.clone();
                            let confirm: bj_exec::ConfirmFn = Box::new(move |reason: &str| {
                                sh.ask(AskKind::Risky, &format!("Should I {}?", speakable(reason)), Duration::from_secs(20))
                            });
                            let intent = format!("open {name}");
                            shared.send(Event::Step { id, text: intent.clone() });
                            res = bj_exec::run_command(p.as_mut(), &intent, Instant::now(), planner.clone(), confirm, target, opts);
                        } else {
                            // Not offered again for these words this session: the next try goes to
                            // the next likely name, or the planner.
                            if let Some(bj_exec::reflex::Reflex::Open(heard)) = bj_exec::reflex::parse(&job.intent) {
                                bj_exec::reject_suggestion(&heard, &name);
                            }
                            res = Ok((Outcome::Failed("not what you meant".into()), "simple"));
                        }
                    }
                }
                if aura {
                    bj_platform::overlay::working(false);
                }
                let ms = job.t_submit.elapsed().as_millis() as u32;
                let (outcome, ok, route) = match res {
                    Ok((Outcome::Done, r)) => ("Done".to_string(), true, r),
                    Ok((Outcome::Killed, r)) => {
                        // Stop means stop: requests said while this one ran are dropped too.
                        shared.cancel_below.store(shared.next_id.load(Ordering::SeqCst), Ordering::SeqCst);
                        let why = match kill_reason() {
                            "takeover" => "Stopped: you used the mouse or keyboard",
                            "esc" => "Stopped (Esc)",
                            _ => "Stopped",
                        };
                        shared.say(why);
                        (why.to_string(), false, r)
                    }
                    Ok((Outcome::Asked(q), r)) => {
                        // Keep listening for the answer (no wake word needed); it comes back
                        // as the same request with the answer added.
                        *shared.follow.lock().unwrap() = Some(FollowUp {
                            intent: job.intent.clone(),
                            question: q.clone(),
                            until: Instant::now() + Duration::from_secs(FOLLOW_SECS),
                        });
                        bj_platform::overlay::note(&q, FOLLOW_SECS * 1000);
                        (format!("Question: {q}"), false, r)
                    }
                    Ok((Outcome::Failed(why), r)) => {
                        if why.contains("declined") {
                            shared.say("Okay, I didn't do it.");
                        } else if !why.contains("not what you") {
                            shared.say(&format!("Couldn't do that: {}", plain_reason(&why)));
                        }
                        (format!("Not done: {why}"), false, r)
                    }
                    Err(e) => {
                        shared.say(&format!("Something went wrong: {}", plain_reason(&format!("{e:#}"))));
                        (format!("Error: {e:#}"), false, "ai")
                    }
                };
                shared.busy.store(false, Ordering::SeqCst);
                shared.active.lock().unwrap().retain(|(i, _, _)| *i != job.id);
                diary::write(
                    "result",
                    json!({ "id": job.id, "ok": ok, "outcome": outcome, "route": route, "ms": ms, "trace": bj_exec::last_trace().map(|p| p.display().to_string()) }),
                );
                *shared.last_done.lock().unwrap() = Some((job.id, job.intent.clone()));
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
    pub language: String,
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
            lo.language = cfg.language.clone();
            // Spelling hints: the apps this user opens by voice, so their names come out right.
            let names = diary::opened_names(12);
            if !names.is_empty() {
                lo.vocabulary = format!("Open {}.", names.join(", "));
            }
            let hear = Arc::new(Mutex::new(String::new()));
            spawn_hearing_context(shared.clone(), meter.clone(), hear.clone(), stop.clone());
            let mut follow_until: Option<Instant> = None;
            // How loud the user's own voice is: much quieter sentences are someone farther away.
            let mut user_level = bj_voice::UserLevel::default();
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
                    diary::write("voice", json!({ "what": "could not start", "error": format!("{e:#}") }));
                    shared.send(Event::VoiceError(format!("{e:#}")));
                    return;
                }
            };
            if std::mem::take(&mut reconnecting) {
                shared.send(Event::Info("Microphone is back.".into()));
            }
            eprintln!("[voice] ready: {} on {}, {} ({})", listener.model, if listener.gpu { "GPU" } else { "CPU" }, if worker_exe.is_some() { "own process" } else { "in process" }, listener.mic);
            shared.send(Event::VoiceReady { mic: listener.mic.clone(), model: listener.model.clone(), gpu: listener.gpu, neural: listener.neural });
            *shared.ptt.lock().unwrap() = Some(listener.hold.clone());
            while !stop.load(Ordering::SeqCst) {
                if listener.crashed.load(Ordering::SeqCst) {
                    drop(listener);
                    crashes.retain(|t| t.elapsed() < Duration::from_secs(300));
                    crashes.push(Instant::now());
                    diary::write("voice", json!({ "what": "speech process stopped", "crashes_5min": crashes.len() }));
                    if crashes.len() >= 3 {
                        shared.send(Event::VoiceError("Speech recognition keeps stopping. See the log (Settings > About) and restart bungeejump.".into()));
                        return;
                    }
                    shared.send(Event::Info("Voice stopped unexpectedly. Restarting it…".into()));
                    std::thread::sleep(Duration::from_secs(1));
                    continue 'mic;
                }
                if listener.lost.load(Ordering::SeqCst) {
                    diary::write("voice", json!({ "what": "microphone lost" }));
                    shared.send(Event::Info("The microphone went away (unplugged?). Waiting for it to come back…".into()));
                    reconnecting = true;
                    drop(listener);
                    std::thread::sleep(Duration::from_secs(2));
                    continue 'mic;
                }
                meter.level.store(listener.level.load(Ordering::Relaxed), Ordering::Relaxed);
                {
                    let h = hear.lock().unwrap().clone();
                    let mut c = listener.context.lock().unwrap();
                    if *c != h {
                        *c = h;
                    }
                }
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
                // Paused keeps the microphone muted (speaking unmutes it when done).
                if shared.paused.load(Ordering::SeqCst) && !shared.mute.load(Ordering::SeqCst) {
                    shared.mute.store(true, Ordering::SeqCst);
                }
                let t = match listener.rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(t) => t,
                    Err(RecvTimeoutError::Timeout) => continue,
                    // A stopped voice process is handled at the top of the loop.
                    Err(RecvTimeoutError::Disconnected) if listener.crashed.load(Ordering::SeqCst) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                // Paused: nothing heard does anything (the microphone is muted too).
                if shared.paused.load(Ordering::SeqCst) {
                    continue;
                }
                // For the log: the kind of sentence and its timing, never the words.
                let kind = match &t.heard {
                    bj_voice::Heard::Command(_) => "command",
                    bj_voice::Heard::WakeOnly => "wake word",
                    bj_voice::Heard::Other(_) => "not for us",
                };
                eprintln!("[voice] sentence: {kind}, {} words, sure {:.2}, ready {} ms after speech", t.text.split_whitespace().count(), t.conf, t.latency.as_millis());
                let s = simple(&t.text);
                // Spoken while the talk key was held (or hands-free is on): a command, even when
                // paused and without the wake word.
                let end = Instant::now().checked_sub(t.latency).unwrap_or_else(Instant::now);
                let start = end.checked_sub(Duration::from_millis(t.audio_ms as u64)).unwrap_or(end);
                let keyed = shared.keyed(start, end);
                let quiet = matches!(t.heard, Heard::Other(_)) && !keyed && shared.follow_up().is_none() && !shared.asking();
                diary::write(
                    "heard",
                    json!({
                        "text": if quiet { diary::ignored_text(&t.text) } else { json!(t.text.trim()) },
                        "kind": kind, "sure": (t.conf as f64 * 100.0).round() / 100.0, "unsure": matches!(t.check, Check::Unsure { .. }),
                        "unsure_words": if quiet { json!([]) } else { json!(t.unsure) },
                        "ready_ms": t.latency.as_millis() as u64, "audio_ms": t.audio_ms, "keyed": keyed, "level_db": (t.level_db as f64).round(),
                        "paused": shared.paused.load(Ordering::SeqCst), "busy": shared.busy.load(Ordering::SeqCst),
                    }),
                );
                // 1. "stop" aborts a running task, even while paused.
                if task_running() && (STOP.contains(&s.as_str()) || s.starts_with("stop ")) {
                    stop_current();
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    continue;
                }
                // "Stop" with nothing running was meant for us (a task that just ended): not a new task.
                // "stop the music" and the like still run.
                if !task_running() && STOP.contains(&s.as_str()) {
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    shared.send(Event::Info("Nothing is running.".into()));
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
                            bj_exec::mark_spoken(&cmd, &t.unsure);
                            let _ = jobs.send(Job { id, intent: cmd, t_submit: Instant::now(), verify: None });
                        }
                    }
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    continue;
                }
                // 2b. After "that's wrong": this sentence says what went wrong.
                let pending_note = shared.note_for.lock().unwrap().take().filter(|(_, until)| Instant::now() < *until);
                if let Some((id, _)) = pending_note {
                    diary::write("flag_note", json!({ "id": id, "note": t.text.trim() }));
                    // Learn from it: the next similar request gets this note as a lesson.
                    if let Some((_, intent)) = shared.last_done.lock().unwrap().clone().filter(|(d, _)| *d == id) {
                        bj_exec::knowledge::Knowledge::open().add_lesson(&intent, t.text.trim());
                    }
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    shared.send(Event::Info("Noted. Thanks, that helps.".into()));
                    continue;
                }
                // 2c. "That's wrong" / "that didn't work": mark the last request as failed.
                if diary::is_flag(&s) {
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                    let last = shared.last_done.lock().unwrap().clone();
                    if let Some((id, intent)) = last {
                        diary::write("flag", json!({ "id": id, "intent": intent, "how": "voice" }));
                        shared.send(Event::Flagged { id });
                        *shared.note_for.lock().unwrap() = Some((id, Instant::now() + Duration::from_secs(20)));
                        shared.say("Sorry about that. What went wrong?");
                        shared.send(Event::Info("Marked as not working. What went wrong? (just say it)".into()));
                    }
                    continue;
                }
                if shared.paused.load(Ordering::SeqCst) && !keyed {
                    continue;
                }
                let words = match &t.heard {
                    Heard::Command(c) | Heard::Other(c) => c.clone(),
                    Heard::WakeOnly => String::new(),
                };
                // 3. The answer to a question bungeejump asked ("What should it say?").
                if let Some(f) = shared.follow_up().filter(|_| !starts_new_task(&words)) {
                    let playing = t.speakers != bj_voice::echo::Speakers::Quiet;
                    let unsure = matches!(t.check, Check::Unsure { .. });
                    let cancel = NO.contains(&s.as_str()) || s == "cancel" || s == "never mind";
                    if !words.trim().is_empty() && !keyed && !cancel && (!answer_clear(&words, t.conf, unsure, playing) || user_level.far(t.level_db)) {
                        diary::write("dropped", json!({ "why": "unclear answer", "speakers": playing, "sure": (t.conf as f64 * 100.0).round() / 100.0 }));
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Ignored });
                        continue;
                    }
                    if !words.trim().is_empty() {
                        shared.follow.lock().unwrap().take();
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                        if NO.contains(&s.as_str()) || s == "cancel" || s == "never mind" {
                            shared.send(Event::Info("Okay, left it there.".into()));
                            continue;
                        }
                        beep();
                        user_level.heard(t.level_db);
                        let id = shared.id();
                        shared.send(Event::VoiceJob { id, intent: words.trim().to_string(), heard_ms: t.latency.as_millis() as u32 });
                        let intent = f.with_answer(&words);
                        bj_exec::mark_spoken(&intent, &t.unsure);
                        let _ = jobs.send(Job { id, intent, t_submit: Instant::now() - t.latency, verify: None });
                        continue;
                    }
                }
                // Hands-free (or always-on) hears the room: noise read as words, other people, a
                // video. Only what was clearly said to the computer goes on.
                let held = keyed && shared.talk.load(Ordering::SeqCst) != TALK_FREE;
                let unsure = matches!(t.check, Check::Unsure { .. });
                let playing = t.speakers != bj_voice::echo::Speakers::Quiet;
                // Much quieter than the user's own voice: a TV across the room, people behind.
                if !keyed && user_level.far(t.level_db) {
                    diary::write("dropped", json!({ "why": "far", "speakers": playing, "level_db": (t.level_db as f64).round() }));
                    shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Ignored });
                    continue;
                }
                if !held && !hands_free_takes(&t.heard, &t.text, t.conf, unsure, playing) {
                    diary::write("dropped", json!({ "why": "unclear", "speakers": playing, "sure": (t.conf as f64 * 100.0).round() / 100.0 }));
                    continue;
                }
                let key_only = shared.key_only.load(Ordering::SeqCst);
                if shared.wake_now.swap(false, Ordering::SeqCst) {
                    follow_until = Some(Instant::now() + Duration::from_secs(8));
                }
                let open = keyed || follow_until.is_some_and(|u| Instant::now() < u);
                let cmd = match &t.heard {
                    _ if keyed && !words.trim().is_empty() => words.trim().to_string(),
                    Heard::Command(_) | Heard::WakeOnly | Heard::Other(_) if key_only && !open => {
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Ignored });
                        continue;
                    }
                    Heard::Command(c) => c.clone(),
                    Heard::WakeOnly => {
                        beep();
                        follow_until = Some(Instant::now() + Duration::from_secs(6));
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Wake });
                        continue;
                    }
                    Heard::Other(o) if open => o.clone(),
                    // "It still hasn't aligned", said right after a request: that request did not
                    // work. Mark it, and run this with the session's running memory, which says what
                    // "it" is.
                    Heard::Other(o) if is_complaint(o) && bj_exec::recent::last_within(Duration::from_secs(90)).is_some() => {
                        if let Some((id, intent)) = shared.last_done.lock().unwrap().clone() {
                            diary::write("flag", json!({ "id": id, "intent": intent, "how": "complaint" }));
                            shared.send(Event::Flagged { id });
                        }
                        o.clone()
                    }
                    Heard::Other(_) => {
                        shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Ignored });
                        continue;
                    }
                };
                follow_until = None;
                // Words speech-to-text tends to get wrong ("charge gpt", "status quo", "new chart" in a
                // chat app).
                let front = shared.front.lock().unwrap().as_ref().map(|w| format!("{} {}", w.title, w.process)).unwrap_or_default();
                let fixed = bj_voice::fix_heard(&cmd, &front);
                if fixed != cmd {
                    diary::write("fixed", json!({ "from": cmd, "to": fixed }));
                }
                let cmd = fixed;
                shared.send(Event::Heard { text: t.text.clone(), kind: HeardKind::Command });
                // Said again while the first is still queued or running (the user thought it was not
                // heard): once is enough. Repeats of simple commands ("scroll down") are meant.
                if bj_exec::reflex::parse(&cmd).is_none() && !keyed {
                    let dup = shared.active.lock().unwrap().iter().any(|(_, a, at)| at.elapsed() < Duration::from_secs(45) && same_request(a, &cmd));
                    if dup {
                        diary::write("dropped", json!({ "why": "repeat", "intent": cmd }));
                        shared.send(Event::Info(format!("Already on it: “{cmd}”")));
                        continue;
                    }
                }
                if shared.busy.load(Ordering::SeqCst) && task_running() && is_steer(&cmd) {
                    // A correction for the task in progress ("no, the other one", "up, up", "bigger"):
                    // the planner reads it at its next step instead of it waiting in the queue.
                    diary::write("steer", json!({ "text": cmd }));
                    shared.steer.lock().unwrap().push(cmd.clone());
                    shared.send(Event::Info(format!("Steering: “{cmd}”")));
                    continue;
                }
                if shared.busy.load(Ordering::SeqCst) {
                    // Said on purpose (key held, or a clear command): do it next. Chatter heard in
                    // hands-free mode while a task runs is dropped.
                    let deliberate = (keyed && shared.talk.load(Ordering::SeqCst) != TALK_FREE) || matches!(t.heard, Heard::Command(_));
                    if !deliberate {
                        continue;
                    }
                    shared.send(Event::Info(format!("Next: “{cmd}”")));
                }
                let policy = shared.run.lock().unwrap().verify;
                let verify = match (policy, &t.check) {
                    (Verify::Never, _) => None,
                    (_, Check::Unsure { alt }) => Some(alt.clone()),
                    (Verify::Always, _) => Some(None),
                    (Verify::Smart, _) => None,
                };
                beep();
                user_level.heard(t.level_db);
                let id = shared.id();
                shared.active.lock().unwrap().push((id, cmd.clone(), Instant::now()));
                shared.send(Event::VoiceJob { id, intent: cmd.clone(), heard_ms: t.latency.as_millis() as u32 });
                bj_exec::mark_spoken(&cmd, &t.unsure);
                let _ = jobs.send(Job { id, intent: cmd, t_submit: Instant::now() - t.latency, verify });
            }
            break;
            }
        })
        .expect("spawn voice");
}

/// "It still hasn't aligned", "nothing happened", "that's not it": the last request did not work.
pub fn is_complaint(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!', '?']).to_lowercase().replace('’', "'");
    const START: &[&str] = &["it still", "still ", "it didn't", "it did not", "it hasn't", "it haven't", "it has not", "it's still",
        "that didn't", "that did not", "that's not", "that is not", "it's not", "it is not", "nothing happened", "nothing changed",
        "not working", "it doesn't", "it does not", "that doesn't", "try again", "do it again", "you didn't", "you did not",
        "you haven't", "you have not", "it's wrong", "that's wrong", "wrong one", "not there"];
    START.iter().any(|p| t.starts_with(p)) && t.split_whitespace().count() <= 16
}

/// A new, standalone request ("open the camera app", "go to gmail"), even when said while a
/// question is open: it is run on its own, not taken as the answer.
pub fn starts_new_task(cmd: &str) -> bool {
    let c = cmd.trim().trim_end_matches(['.', '!', '?']).to_lowercase();
    const VERBS: &[&str] = &["open ", "launch ", "close ", "quit ", "play ", "search ", "go to ", "switch to ", "take me to ",
        "pause", "stop", "mute", "unmute", "volume ", "scroll ", "go back", "minimize", "maximize", "lock "];
    VERBS.iter().any(|v| {
        let v = v.trim();
        c == v || c.starts_with(&format!("{v} "))
    }) && !c.starts_with("open with ")
}

/// Does this, said while a task runs, correct that task rather than start a new one?
/// "no, the other one", "not that", "up up", "bigger", "make it heavier", "actually use blue".
pub fn is_steer(cmd: &str) -> bool {
    let c = cmd.trim().to_lowercase();
    let first = c.split_whitespace().next().unwrap_or("");
    const START: &[&str] = &["no", "nope", "not", "wait", "actually", "instead", "also", "more", "less", "bigger", "smaller",
        "larger", "heavier", "lighter", "darker", "brighter", "up", "down", "left", "right", "that's", "thats", "this", "it's",
        "its", "too", "again", "faster", "slower", "keep", "don't", "dont", "higher", "lower", "other", "the", "try", "wrong",
        "almost", "nearly", "further", "back", "forward", "previous", "next", "continue", "go on", "and", "then", "but"];
    let starts = START.contains(&first);
    // "make it bigger", "change the font", "use a heavier font": edits of what is being made.
    let edit = ["make it ", "make that ", "make this ", "change it", "change the ", "change that", "use ", "try ", "put it ", "move it "]
        .iter().any(|p| c.starts_with(p));
    // A new standalone task ("open spotify", "go to gmail") is queued, not steered.
    let new_task = ["open ", "launch ", "start ", "close ", "quit ", "play ", "search ", "go to ", "switch to ", "send ", "email ", "write ", "compose "]
        .iter().any(|p| c.starts_with(p));
    (starts || edit) && !new_task && c.split_whitespace().count() <= 20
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
    if shared.paused.load(Ordering::SeqCst) {
        beep();
        shared.set_paused(false);
    } else if again {
        shared.set_paused(true);
        *last = Instant::now() - Duration::from_secs(60);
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

/// Turn talk-key presses into listening: hold to talk; a quick double press turns hands-free
/// listening on or off. Also collects the key picked in Settings.
pub fn spawn_talk(shared: Arc<Shared>) {
    use bj_platform::talk::{self, TalkEvent};
    let (tx, rx) = std::sync::mpsc::channel();
    talk::subscribe(tx);
    std::thread::Builder::new()
        .name("bj-talk".into())
        .spawn(move || {
            const TAP: Duration = Duration::from_millis(280);
            const DOUBLE: Duration = Duration::from_millis(450);
            let mut last_tap: Option<Instant> = None;
            let mut was_free = false;
            for e in rx {
                let now = Instant::now();
                match e {
                    TalkEvent::Captured(vk) => {
                        *shared.captured.lock().unwrap() = Some(vk);
                    }
                    TalkEvent::Down => {
                        was_free = shared.talk.load(Ordering::SeqCst) == TALK_FREE;
                        *shared.talk_span.lock().unwrap() = Some(TalkSpan { down: now, up: None });
                        if !was_free {
                            shared.talk.store(TALK_HOLD, Ordering::SeqCst);
                            // Keep the sentence open through pauses until the key is let go.
                            if let Some(h) = shared.ptt.lock().unwrap().as_ref() {
                                h.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                    TalkEvent::Up => {
                        // Letting go ends the sentence now: no waiting for silence.
                        if let Some(h) = shared.ptt.lock().unwrap().as_ref() {
                            h.store(false, Ordering::SeqCst);
                        }
                        let down = shared.talk_span.lock().unwrap().map(|s| s.down).unwrap_or(now);
                        let tap = now.duration_since(down) < TAP;
                        if tap {
                            // A quick tap carries no speech: forget the span.
                            *shared.talk_span.lock().unwrap() = None;
                            let double = last_tap.is_some_and(|t| now.duration_since(t) < DOUBLE);
                            last_tap = if double { None } else { Some(now) };
                            if double {
                                shared.set_hands_free(!was_free);
                                beep();
                            } else if !was_free {
                                shared.talk.store(TALK_IDLE, Ordering::SeqCst);
                            }
                        } else {
                            last_tap = None;
                            if let Some(sp) = shared.talk_span.lock().unwrap().as_mut() {
                                sp.up = Some(now);
                            }
                            if !was_free {
                                shared.talk.store(TALK_IDLE, Ordering::SeqCst);
                            }
                        }
                    }
                }
                shared.ctx.request_repaint();
            }
        })
        .expect("spawn talk");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_free_drops_noise_and_chatter() {
        let cmd = |t: &str| Heard::Command(t.to_lowercase());
        let other = |t: &str| Heard::Other(t.to_lowercase());
        assert!(hands_free_takes(&cmd("New tab"), "New Tab.", 0.44, false, false));
        assert!(hands_free_takes(&cmd("Go back"), "Go back.", 0.48, false, false));
        assert!(!hands_free_takes(&cmd("zoom"), "Zoom.", 0.39, true, false));
        assert!(hands_free_takes(&other("first profile"), "First profile.", 0.6, false, false));
        assert!(!hands_free_takes(&other("pass profile"), "Pass profile.", 0.63, true, false));
        assert!(!hands_free_takes(&other("what happened buddy"), "Hi! What happened, buddy?", 0.63, false, false));
        assert!(!hands_free_takes(&other("lovely"), "Lovely.", 0.49, false, false));
        assert!(!hands_free_takes(&other("what"), "What?", 0.66, false, false));
        // Answers to an open question (from a real session's diary): noise words are not answers.
        assert!(!answer_clear("Tupagun.", 0.35, false, false));
        assert!(!answer_clear("Book.", 0.59, false, false));
        assert!(answer_clear("Ravi.", 0.82, false, false));
        assert!(answer_clear("Say welcome to the team.", 0.7, false, false));
        assert!(!answer_clear("Say welcome to the team.", 0.7, true, false));
        assert!(!answer_clear("Say welcome to the team.", 0.65, false, true));
        // A video playing: an unsure command needs a better score, chatter a much better one.
        assert!(!hands_free_takes(&cmd("go on"), "Go on.", 0.56, true, true));
        assert!(hands_free_takes(&cmd("open youtube"), "Open YouTube.", 0.92, false, true));
        assert!(!hands_free_takes(&other("i need it"), "I need it.", 0.64, false, true));
    }

    #[test]
    fn speech_counts_only_while_the_key_is_used() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // Held from 1 s to 4 s.
        let span = Some(TalkSpan { down: at(1000), up: Some(at(4000)) });
        assert!(keyed(TALK_IDLE, span, at(1200), at(3500)));
        // Started a moment before the key went down (the speech detector keeps a little audio from before).
        assert!(keyed(TALK_IDLE, span, at(800), at(2000)));
        // Long before or after: not for us.
        assert!(!keyed(TALK_IDLE, span, at(100), at(500)));
        assert!(!keyed(TALK_IDLE, span, at(5000), at(6000)));
        // Still held.
        assert!(keyed(TALK_HOLD, Some(TalkSpan { down: at(1000), up: None }), at(1500), at(1900)));
        // Hands-free takes everything; nothing pressed takes nothing.
        assert!(keyed(TALK_FREE, None, at(0), at(10)));
        assert!(!keyed(TALK_IDLE, None, at(0), at(10)));
    }

    #[test]
    fn an_answer_goes_back_with_its_question() {
        let f = FollowUp { intent: "draft an email".into(), question: "What should it say?".into(), until: Instant::now() };
        assert_eq!(f.with_answer(" tell amma I'll be late "), "draft an email\nYou asked: “What should it say?” The user answered: “tell amma I'll be late”");
    }

    #[test]
    fn complaints() {
        assert!(is_complaint("It still haven't aligned."));
        assert!(is_complaint("Nothing happened"));
        assert!(is_complaint("it didn't move it to the top"));
        assert!(is_complaint("You didn't add the battery icon"));
        assert!(!is_complaint("what a nice day"));
        assert!(!is_complaint("it's raining outside so I'll stay in today"));
    }

    #[test]
    fn new_tasks_are_not_answers() {
        assert!(starts_new_task("Open Camera app."));
        assert!(starts_new_task("go to gmail"));
        assert!(starts_new_task("stop"));
        assert!(!starts_new_task("tell amma I'll be late"));
        assert!(!starts_new_task("start by saying hello"));
        assert!(!starts_new_task("the second one"));
        assert!(!starts_new_task("stopwatch app is fine"));
    }

    #[test]
    fn repeats_are_spotted() {
        assert!(same_request("align the status bar to the top", "align the status bar to the top here"));
        assert!(same_request("Create a new frame for iPhone.", "create new frame for iphone"));
        assert!(!same_request("go to the second page", "go to the third page"));
        assert!(!same_request("draw a circle", "draw a square"));
        assert!(!same_request("open paint", "close paint"));
    }

    #[test]
    fn corrections_steer_new_tasks_queue() {
        for c in ["no the other one", "up up up", "make it bigger", "not that font", "actually use a heavier font", "change the color", "that's wrong", "bigger"] {
            assert!(is_steer(c), "{c}");
        }
        for c in ["open spotify", "go to gmail", "play arijit singh on youtube", "search for cats", "close it"] {
            assert!(!is_steer(c), "{c}");
        }
    }
}
