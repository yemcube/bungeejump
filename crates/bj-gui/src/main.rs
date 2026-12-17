//! bungeejump desktop app.
//!
//! A slim always-on-top pill shows, in one line, what you are saying (live captions), what it
//! understood and what it is doing. It asks back when it is not sure it heard you right, or before
//! risky steps. Double-click it (or the expand button) for the full window: a field in the state's
//! colour with the character and your words, and pages for now, history, usage and settings.
//! Tray: show/hide, pause, quit. Ctrl+Alt+Space: listen now / pause.
//!
//! Motion: everything moves on springs (`motion`), the logo is a character (`mascot`), and
//! nothing repaints once it all has settled.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod diary;
mod icon_art;
mod mascot;
mod motion;
mod onboard;
mod ui;

use agent::{AskKind, Event, HeardKind, Job, Meter, RunCfg, Shared, Source, Verify, VoiceConfig};
use bj_exec::Mode;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use mascot::{Mascot, Pose};
use motion::Feel;
use ui::{icon, Theme};

/// Pill height and width range (points), and the room around it for its bounce (the window is
/// clipped to the capsule, so the margin is never visible).
const PILL_H: f32 = 48.0;
const PILL_MIN: f32 = 300.0;
const PILL_MAX: f32 = 660.0;
const MARGIN: f32 = 5.0;
const CAPTION_W: f32 = 46.0;
/// Height of the full window's top row (name, tabs, caption buttons).
const TOP_H: f32 = 54.0;
const FULL: Vec2 = Vec2::new(940.0, 680.0);
/// Seconds per state in `--demo`.
const DEMO_STEP: f32 = 3.2;
/// Visualiser history: samples per second and length.
const LEVEL_HZ: f32 = 30.0;

/// Languages offered for speech: Whisper code, name.
const LANGS: &[(&str, &str)] = &[("en", "English"), ("auto", "Any language"), ("hi", "Hindi"), ("kn", "Kannada"), ("ta", "Tamil"), ("te", "Telugu"), ("ml", "Malayalam"), ("mr", "Marathi"), ("bn", "Bengali")];

#[derive(Clone, PartialEq)]
struct Settings {
    mic: Option<String>,
    speak: bool,
    silence_ms: u32,
    wake: bool,
    /// 0 ask when unsure, 1 always ask, 2 never ask.
    verify: u8,
    fast_model: bool,
    live_captions: bool,
    /// Spoken language for the speech model: "en", "auto", "hi", "kn", "ta", "te".
    lang: String,
    takeover: bool,
    /// 0 act, 1 guide, 2 dry run.
    mode: u8,
    background: bool,
    show_targets: bool,
    /// Glow along the screen's edges while a task runs.
    aura: bool,
    /// Keep the diary (what it heard and did, on this PC) for looking into failures.
    diary: bool,
    /// The talk key (Windows virtual-key code; 0 off): hold to talk, double-press for hands-free.
    talk_key: u32,
    /// Only act on speech while the talk key is used.
    key_only: bool,
    compact: bool,
    pos: Option<(f32, f32)>,
    /// AI provider chosen in the app ("" = use `.env`). The key lives in the OS credential store.
    provider: String,
    model: String,
    base_url: String,
    /// The first-run steps were completed.
    onboarded: bool,
    /// How it listens, kept across restarts: 0 paused, 1 listening, 2 hands-free.
    listen: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mic: None,
            speak: true,
            silence_ms: 450,
            wake: false,
            verify: 0,
            fast_model: false,
            live_captions: true,
            lang: "en".into(),
            takeover: true,
            mode: 0,
            background: false,
            show_targets: true,
            aura: true,
            diary: true,
            talk_key: bj_platform::talk::DEFAULT_KEY,
            key_only: false,
            compact: true,
            pos: None,
            provider: String::new(),
            model: String::new(),
            base_url: String::new(),
            onboarded: false,
            listen: 1,
        }
    }
}

impl Settings {
    fn load(s: Option<&dyn eframe::Storage>) -> Settings {
        let Some(text) = s.and_then(|s| s.get_string("settings2")) else { return Settings::default() };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let d = Settings::default();
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        let n = |k: &str, d: u64| v[k].as_u64().unwrap_or(d);
        Settings {
            mic: v["mic"].as_str().map(String::from),
            speak: b("speak", d.speak),
            silence_ms: n("silence_ms", d.silence_ms as u64) as u32,
            wake: b("wake", d.wake),
            verify: n("verify", d.verify as u64).min(2) as u8,
            fast_model: b("fast_model", d.fast_model),
            live_captions: b("live_captions", d.live_captions),
            lang: v["lang"].as_str().filter(|l| LANGS.iter().any(|(c, _)| c == l)).unwrap_or("en").to_string(),
            takeover: b("takeover", d.takeover),
            mode: n("mode", d.mode as u64).min(2) as u8,
            background: b("background", d.background),
            show_targets: b("show_targets", d.show_targets),
            aura: b("aura", d.aura),
            diary: b("diary", d.diary),
            talk_key: n("talk_key", d.talk_key as u64).min(255) as u32,
            key_only: b("key_only", d.key_only),
            compact: b("compact", d.compact),
            provider: v["provider"].as_str().unwrap_or_default().to_string(),
            model: v["model"].as_str().unwrap_or_default().to_string(),
            base_url: v["base_url"].as_str().unwrap_or_default().to_string(),
            onboarded: b("onboarded", d.onboarded),
            listen: n("listen", d.listen as u64).min(2) as u8,
            pos: match (v["x"].as_f64(), v["y"].as_f64()) {
                (Some(x), Some(y)) => Some((x as f32, y as f32)),
                _ => None,
            },
        }
    }
    fn to_json(&self) -> String {
        serde_json::json!({
            "mic": self.mic, "speak": self.speak, "silence_ms": self.silence_ms, "wake": self.wake, "verify": self.verify,
            "fast_model": self.fast_model, "live_captions": self.live_captions, "lang": self.lang, "takeover": self.takeover, "mode": self.mode,
            "background": self.background, "show_targets": self.show_targets, "compact": self.compact,
            "talk_key": self.talk_key, "key_only": self.key_only, "aura": self.aura, "diary": self.diary,
            "x": self.pos.map(|p| p.0), "y": self.pos.map(|p| p.1),
            "provider": self.provider, "model": self.model, "base_url": self.base_url, "onboarded": self.onboarded,
            "listen": self.listen,
        })
        .to_string()
    }
    fn run_cfg(&self) -> RunCfg {
        RunCfg {
            mode: match self.mode {
                1 => Mode::Guide,
                2 => Mode::DryRun,
                _ => Mode::Act,
            },
            background: self.background,
            show_targets: self.show_targets,
            aura: self.aura,
            verify: match self.verify {
                1 => Verify::Always,
                2 => Verify::Never,
                _ => Verify::Smart,
            },
        }
    }
    /// The provider the app chose, or None to use `.env`.
    fn provider_cfg(&self) -> Option<bj_brain::providers::ProviderConfig> {
        (!self.provider.is_empty()).then(|| bj_brain::providers::ProviderConfig {
            provider: self.provider.clone(),
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            key: None,
        })
    }
    /// Settings that need the voice thread restarted.
    fn voice_key(&self) -> (Option<String>, u32, bool, bool, bool, String) {
        (self.mic.clone(), self.silence_ms, self.wake, self.fast_model, self.live_captions, self.lang.clone())
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Now,
    History,
    Usage,
    Settings,
}

struct Item {
    id: u64,
    intent: String,
    source: Source,
    state: ItemState,
    route: &'static str,
    total_ms: Option<u32>,
    heard_ms: Option<u32>,
    step: String,
    detail: String,
    finished: Option<Instant>,
    created: Instant,
    /// Marked by the user as not working ("that's wrong", or in History).
    flagged: bool,
    /// What it is doing now ("Thinking…"), until the next step starts.
    status: String,
    /// The stages of a longer request and the one it is on (1-based; 0 = planned, not started).
    plan: Vec<String>,
    at: usize,
    /// When it started running (not when it was heard: it may wait in the queue).
    started: Option<Instant>,
}

#[derive(PartialEq, Clone, Copy)]
enum ItemState {
    Queued,
    Working,
    Done,
    Failed,
}

enum TrayCmd {
    ShowBar,
    OpenWindow,
    HideBar,
    TogglePause,
    Quit,
}

struct VoiceInfo {
    mic: String,
    model: String,
    gpu: bool,
    neural: bool,
}

/// The state the pill shows (colour and motion).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mood {
    Idle,
    Hearing,
    Thinking,
    Working,
    Asking,
    Done,
    Failed,
    Paused,
    Problem,
}

#[derive(Clone)]
struct Line {
    mood: Mood,
    text: String,
    sub: String,
}

struct App {
    shared: Arc<Shared>,
    events: Receiver<Event>,
    jobs: Sender<Job>,
    meter: Arc<Meter>,
    voice_stop: Arc<AtomicBool>,
    root: std::path::PathBuf,
    settings: Settings,
    mics: Vec<String>,
    page: Page,
    input: String,
    items: VecDeque<Item>,
    heard: Option<(String, HeardKind, Instant)>,
    ask: Option<(AskKind, String, Instant)>,
    planner: Option<Result<String, String>>,
    voice: Option<VoiceInfo>,
    voice_error: Option<String>,
    toast: Option<(String, Instant)>,
    /// Stop was pressed: say so at once, before the run has wound down.
    stopping: Option<Instant>,
    tray_rx: Receiver<TrayCmd>,
    _tray: Option<tray_icon::TrayIcon>,
    quitting: bool,
    hwnd: Option<isize>,
    #[cfg_attr(not(windows), allow(dead_code))]
    style_compact: Option<bool>,
    placed: bool,
    theme: Theme,
    // Pill animation state.
    levels: VecDeque<f32>,
    level_at: Instant,
    shown: Option<Line>,
    mood_since: Instant,
    prev: Option<Line>,
    mascot: Mascot,
    mascot_at: Option<Pos2>,
    mascot_due: Option<f64>,
    page_fresh: bool,
    region: Option<[i32; 5]>,
    toast_gen: u64,
    /// Settings is waiting for the user to press the new talk key.
    capturing: bool,
    /// What it knows about the user (Settings), loaded when the page opens.
    know: Option<bj_exec::knowledge::Knowledge>,
    know_input: String,
    /// `--demo`: a scripted run through every state (no microphone needed).
    demo: Option<(Instant, usize)>,
    win_w: f32,
    center_x: Option<f32>,
    usage: Option<(bj_exec::usage::Summary, Instant)>,
    /// First run and Settings → AI provider.
    form: onboard::ProviderForm,
    onboard_step: usize,
    onboard_shown: Instant,
}

fn icon_rgba(size: u32) -> Vec<u8> {
    icon_art::render(size)
}

fn repo_root() -> std::path::PathBuf {
    if let Ok(h) = std::env::var("BJ_HOME") {
        return h.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    for a in exe.ancestors() {
        if a.join("models").is_dir() || a.join("bench").join("suite").is_dir() {
            return a.to_path_buf();
        }
    }
    exe.parent().map(|p| p.to_path_buf()).unwrap_or_default()
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// "anthropic:claude-haiku-5-5" -> "Claude Haiku 5.5"
fn pretty_model(m: &str) -> String {
    let m = m.rsplit(':').next().unwrap_or(m).trim();
    let Some(rest) = m.strip_prefix("claude-") else { return m.to_string() };
    let (mut words, mut ver) = (vec!["Claude".to_string()], vec![]);
    for p in rest.split('-') {
        if p.chars().all(|c| c.is_ascii_digit()) {
            if p.len() < 3 {
                ver.push(p.to_string());
            }
        } else {
            let mut c = p.chars();
            words.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
        }
    }
    if !ver.is_empty() {
        words.push(ver.join("."));
    }
    words.join(" ")
}

fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

fn usd(x: f64) -> String {
    if x == 0.0 {
        "$0".into()
    } else if x < 0.01 {
        format!("${:.4}", x)
    } else {
        format!("${:.2}", x)
    }
}

fn route_label(route: &str) -> &'static str {
    match route {
        "" => "",
        "simple" | "exact" | "memory" => "no AI",
        _ => "AI",
    }
}

fn meta(it: &Item) -> String {
    let mut m = vec![];
    let r = route_label(it.route);
    if !r.is_empty() {
        m.push(r.to_string());
    }
    if let Some(ms) = it.total_ms {
        m.push(format!("{:.1}s", ms as f32 / 1000.0));
    }
    if let Some(h) = it.heard_ms {
        m.push(format!("understood in {h} ms"));
    }
    m.join("  ·  ")
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> App {
        ui::install(&cc.egui_ctx);
        // The .env next to the repo (API keys, provider) must be loaded before the planner starts.
        let root = repo_root();
        if std::env::current_dir().map(|d| !d.join(".env").exists()).unwrap_or(true) {
            let _ = std::env::set_current_dir(&root);
        }
        let mut settings = Settings::load(cc.storage);
        if std::env::args().any(|a| a == "--onboarding") {
            settings.onboarded = false;
        }
        if open_window_flag() {
            settings.compact = false;
        } else if std::env::args().any(|a| a == "--bar") {
            settings.compact = true;
        } else if !settings.onboarded {
            // First run: the window opens to say hello.
            settings.compact = false;
        }
        let (etx, erx) = std::sync::mpsc::channel();
        let (jtx, jrx) = std::sync::mpsc::channel();
        let mute = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            busy: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            speak: AtomicBool::new(settings.speak),
            pending: Default::default(),
            mute: mute.clone(),
            next_id: Default::default(),
            ctx: cc.egui_ctx.clone(),
            events: etx,
            run: Mutex::new(settings.run_cfg()),
            wake_now: AtomicBool::new(false),
            planner: Mutex::new(None),
            talk: Default::default(),
            talk_span: Mutex::new(None),
            key_only: AtomicBool::new(settings.key_only && settings.talk_key != 0),
            captured: Mutex::new(None),
            follow: Mutex::new(None),
            last_done: Mutex::new(None),
            note_for: Mutex::new(None),
            ptt: Mutex::new(None),
            cancel_below: Default::default(),
            steer: Default::default(),
            front: Mutex::new(None),
            active: Default::default(),
        });
        // A click on the on-screen question's Yes or No answers it.
        {
            let sh = shared.clone();
            bj_platform::overlay::on_answer(Box::new(move |yes| {
                sh.answer(yes);
            }));
        }
        match settings.listen {
            0 => shared.set_paused(true),
            2 => shared.set_hands_free(true),
            _ => {}
        }
        diary::set_enabled(settings.diary);
        diary::write("start", serde_json::json!({ "version": env!("CARGO_PKG_VERSION"), "talk_key": settings.talk_key, "key_only": settings.key_only, "wake_word": settings.wake }));
        shared.set_provider(settings.provider_cfg());
        agent::set_takeover(settings.takeover);
        agent::spawn_agent(shared.clone(), jrx);
        agent::spawn_hotkey(shared.clone());
        agent::spawn_front_tracker(shared.clone());
        agent::spawn_talk(shared.clone());
        bj_platform::talk::set_key(settings.talk_key);
        let (tray_tx, tray_rx) = std::sync::mpsc::channel();
        let tray = make_tray(tray_tx, cc.egui_ctx.clone());
        let form = onboard::ProviderForm::from_settings(&settings.provider, &settings.model, &settings.base_url);
        let mut app = App {
            shared,
            events: erx,
            jobs: jtx,
            meter: Arc::new(Meter::default()),
            voice_stop: Arc::new(AtomicBool::new(false)),
            root,
            settings,
            mics: bj_voice::input_devices(),
            page: start_page(),
            input: String::new(),
            items: VecDeque::new(),
            heard: None,
            ask: None,
            planner: None,
            voice: None,
            voice_error: None,
            toast: None,
            stopping: None,
            tray_rx,
            _tray: tray,
            quitting: false,
            hwnd: None,
            style_compact: None,
            placed: false,
            theme: Theme::paper(),
            levels: VecDeque::from(vec![0.0; 40]),
            level_at: Instant::now(),
            shown: None,
            mood_since: Instant::now(),
            prev: None,
            mascot: Mascot::new(),
            mascot_at: None,
            mascot_due: None,
            page_fresh: true,
            region: None,
            toast_gen: 0,
            capturing: false,
            know: None,
            know_input: String::new(),
            demo: std::env::args().any(|a| a == "--demo").then(|| (Instant::now(), usize::MAX)),
            win_w: PILL_MIN + 2.0 * MARGIN,
            center_x: None,
            usage: None,
            form,
            // BJ_OB_STEP=n opens onboarding at step n (screenshots, testing).
            onboard_step: std::env::var("BJ_OB_STEP").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            onboard_shown: Instant::now(),
        };
        app.start_voice();
        if app.onboard_step > 0 {
            let step = app.onboard_step;
            app.onboard_step = 0;
            app.onboard_go(&cc.egui_ctx, step);
        }
        app
    }

    fn model_path(&self) -> Option<std::path::PathBuf> {
        if self.settings.fast_model {
            let d = self.root.join("models");
            for n in ["ggml-small.en.bin", "ggml-base.en.bin"] {
                if d.join(n).is_file() {
                    return Some(d.join(n));
                }
            }
        }
        bj_voice::find_model(None, &self.root).ok()
    }

    fn start_voice(&mut self) {
        self.voice_stop.store(true, Ordering::SeqCst);
        self.voice_stop = Arc::new(AtomicBool::new(false));
        self.meter = Arc::new(Meter::default());
        self.voice = None;
        self.voice_error = None;
        let Some(model) = self.model_path() else {
            self.voice_error = Some("No speech model: put ggml-base.en.bin in the models folder.".into());
            return;
        };
        let cfg = VoiceConfig {
            model,
            vad_model: bj_voice::find_vad(&self.root),
            mic: self.settings.mic.clone(),
            silence_ms: self.settings.silence_ms,
            wake: if self.settings.wake { bj_voice::WakeMode::WakeWord } else { bj_voice::WakeMode::Always },
            live_captions: self.settings.live_captions,
            language: self.settings.lang.clone(),
        };
        agent::spawn_voice(self.shared.clone(), self.jobs.clone(), cfg, self.meter.clone(), self.voice_stop.clone());
    }

    fn submit_typed(&mut self) {
        let intent = self.input.trim().to_string();
        if intent.is_empty() {
            return;
        }
        if self.shared.busy.load(Ordering::SeqCst) {
            self.toast("Still working on the last request. Stop it first.");
            return;
        }
        let id = self.shared.id();
        self.push_item(id, intent.clone(), Source::Typed, None);
        // Typed while bungeejump waits for an answer ("What should it say?"): that answer.
        let follow = self.shared.follow.lock().unwrap().take().filter(|f| Instant::now() < f.until && !agent::starts_new_task(&intent));
        diary::write("typed", serde_json::json!({ "id": id, "text": intent, "answer_to": follow.as_ref().map(|f| f.question.clone()) }));
        let full = match follow {
            Some(f) => f.with_answer(&intent),
            None => intent,
        };
        let _ = self.jobs.send(Job { id, intent: full, t_submit: Instant::now(), verify: None });
        self.input.clear();
    }

    fn push_item(&mut self, id: u64, intent: String, source: Source, heard_ms: Option<u32>) {
        self.items.push_front(Item {
            id,
            intent,
            source,
            state: ItemState::Queued,
            route: "",
            total_ms: None,
            heard_ms,
            step: String::new(),
            detail: String::new(),
            finished: None,
            created: Instant::now(),
            flagged: false,
            status: String::new(),
            plan: vec![],
            at: 0,
            started: None,
        });
        self.items.truncate(200);
    }

    fn toast(&mut self, s: &str) {
        self.toast = Some((s.to_string(), Instant::now()));
        self.toast_gen = (self.toast_gen + 1) % 8;
    }

    fn toggle_pause(&self) {
        let p = !self.shared.paused.load(Ordering::SeqCst);
        self.shared.set_paused(p);
    }

    /// 0 paused, 1 listening, 2 hands-free.
    fn listen_mode(&self) -> u8 {
        if self.shared.paused.load(Ordering::SeqCst) {
            0
        } else if self.shared.hands_free() {
            2
        } else {
            1
        }
    }

    fn set_listen_mode(&mut self, m: u8) {
        match m {
            0 => self.shared.set_paused(true),
            2 => self.shared.set_hands_free(true),
            _ => {
                self.shared.set_hands_free(false);
                self.shared.set_paused(false);
            }
        }
        self.settings.listen = self.listen_mode();
    }

    /// Apply edited settings right away (no Apply button).
    fn apply(&mut self, new: Settings) {
        let before = self.settings.clone();
        let new = Settings { pos: before.pos, compact: before.compact, listen: before.listen, ..new };
        if new == before {
            return;
        }
        self.settings = new;
        self.shared.speak.store(self.settings.speak, Ordering::SeqCst);
        *self.shared.run.lock().unwrap() = self.settings.run_cfg();
        agent::set_takeover(self.settings.takeover);
        if self.settings.talk_key != before.talk_key {
            bj_platform::talk::set_key(self.settings.talk_key);
        }
        self.shared.key_only.store(self.settings.key_only && self.settings.talk_key != 0, Ordering::SeqCst);
        diary::set_enabled(self.settings.diary);
        if self.settings.voice_key() != before.voice_key() {
            self.start_voice();
        }
        if self.settings.provider_cfg() != before.provider_cfg() {
            self.planner = None;
            self.shared.set_provider(self.settings.provider_cfg());
        }
    }

    fn set_compact(&mut self, ctx: &egui::Context, on: bool) {
        self.settings.compact = on;
        self.center_x = None;
        if on {
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(self.win_w, PILL_H + 2.0 * MARGIN)));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            if let Some((x, y)) = self.settings.pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(x, y)));
            }
        } else {
            // No Windows title bar: the window draws its own (caption buttons, drag strip, resize edges).
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(FULL));
            if let Some(mon) = ctx.input(|i| i.viewport().monitor_size) {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(((mon.x - FULL.x) / 2.0).max(0.0), ((mon.y - FULL.y) / 2.0).max(0.0))));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            // Entrance: the field sweeps down and the character bungee-jumps in.
            self.region = Some([0; 5]);
            self.set_region(ctx, None);
            motion::set(ctx, egui::Id::unique("field-h"), TOP_H);
            self.mascot.jump_in();
            self.page_fresh = true;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    }

    /// The pill never takes keyboard focus (the app you are using keeps it) and stays out of the
    /// taskbar; the full window behaves normally.
    #[cfg(windows)]
    fn apply_window_style(&mut self) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (Some(h), compact) = (self.hwnd, self.settings.compact) else { return };
        unsafe {
            // The bar is transparent around its shape, and Windows would draw its own (tool-window)
            // close button there: no system menu while in the bar. winit may put it back, so check.
            let hwnd = HWND(h as *mut _);
            let st = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let sys = WS_SYSMENU.0 as isize;
            let want = if compact { st & !sys } else { st | sys };
            if want != st {
                SetWindowLongPtrW(hwnd, GWL_STYLE, want);
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
            }
        }
        if self.style_compact == Some(compact) {
            return;
        }
        self.style_compact = Some(compact);
        unsafe {
            let hwnd = HWND(h as *mut _);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let bits = (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize;
            let want = if compact { ex | bits } else { ex & !bits };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
            // Full window: Windows 11 rounded corners, a hairline border and the system shadow, with
            // no title bar. The pill draws its own shape and shadow, so DWM keeps out of it.
            use windows::Win32::Graphics::Dwm::*;
            let corner: i32 = if compact { 1 } else { 2 }; // DWMWCP_DONOTROUND / DWMWCP_ROUND
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
            let border: u32 = if compact { 0xFFFF_FFFE } else { 0x00C8_CCC3 }; // DWMWA_COLOR_NONE / COLORREF (BGR)
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(34), &border as *const _ as *const _, 4);
            let dark: i32 = 0;
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as *const _, 4);
            let m = if compact { 0 } else { 1 };
            let margins = windows::Win32::UI::Controls::MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
        }
    }
    #[cfg(not(windows))]
    fn apply_window_style(&mut self) {}

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.events.try_recv() {
            onboard::note_event(self, &e);
            match e {
                Event::AgentReady { planner, error } => {
                    self.planner = Some(match planner {
                        Some(p) => Ok(p),
                        None => Err(error.unwrap_or_default()),
                    })
                }
                Event::VoiceReady { mic, model, gpu, neural } => self.voice = Some(VoiceInfo { mic, model, gpu, neural }),
                Event::VoiceError(e) => self.voice_error = Some(e),
                Event::Heard { text, kind } => self.heard = Some((text, kind, Instant::now())),
                Event::VoiceJob { id, intent, heard_ms } => self.push_item(id, intent, Source::Voice, Some(heard_ms)),
                Event::Started { id } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.state = ItemState::Working;
                        it.started = Some(Instant::now());
                    }
                    self.stopping = None;
                }
                Event::Step { id, text } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.step = text;
                        it.status.clear();
                    }
                }
                Event::Status { id, text } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.status = text;
                    }
                }
                Event::Plan { id, stages } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.plan = stages;
                        it.at = 0;
                    }
                }
                Event::At { id, n } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.at = n.min(it.plan.len().max(1));
                    }
                }
                Event::Finished { id, outcome, ok, route, ms } => {
                    // Memory after every task, so growth can be tied to a kind of task in the log.
                    eprintln!("[task {id}] {} via {route:?} in {ms} ms; memory {:.0} MB", if ok { "done" } else { "failed" }, private_mb());
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.state = if ok { ItemState::Done } else { ItemState::Failed };
                        it.route = route;
                        it.total_ms = (ms > 0).then_some(ms);
                        it.detail = if ok { String::new() } else { outcome };
                        it.finished = Some(Instant::now());
                    }
                    self.ask = None;
                }
                Event::Ask { kind, text } => {
                    self.ask = Some((kind, text, Instant::now()));
                    // Windows draws the question with its buttons on the screen; elsewhere the
                    // window comes up to show it.
                    #[cfg(not(windows))]
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                }
                Event::AskDone => self.ask = None,
                Event::Info(s) => self.toast(&s),
                Event::UsageChanged => self.usage = None,
                Event::Flagged { id } => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.flagged = true;
                    }
                }
            }
        }
        while let Ok(c) = self.tray_rx.try_recv() {
            match c {
                TrayCmd::ShowBar => self.set_compact(ctx, true),
                TrayCmd::OpenWindow => self.set_compact(ctx, false),
                TrayCmd::HideBar => ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false)),
                TrayCmd::TogglePause => self.toggle_pause(),
                TrayCmd::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// Mic level history for the visualiser, sampled at a fixed rate (independent of frame rate).
    fn sample_level(&mut self) {
        let dt = 1.0 / LEVEL_HZ;
        let mut n = (self.level_at.elapsed().as_secs_f32() / dt) as usize;
        if n == 0 {
            return;
        }
        self.level_at = Instant::now();
        let mut lvl = ((self.meter.level_db() + 58.0) / 40.0).clamp(0.0, 1.0);
        if let Some((1, t)) = self.demo_step() {
            // A speaking-like envelope: syllables over a slower phrase contour.
            lvl = (0.35 + 0.45 * (t * 2.1).sin().abs() * (0.6 + 0.4 * (t * 11.0).sin())).clamp(0.0, 1.0);
        }
        n = n.min(self.levels.len());
        for _ in 0..n {
            self.levels.pop_front();
            self.levels.push_back(lvl);
        }
    }

    /// The request running now; else the next one waiting. (Newest items are first, so a request
    /// said while another runs must not hide the one that is running.)
    fn current(&self) -> Option<&Item> {
        self.items.iter().find(|i| i.state == ItemState::Working).or_else(|| self.items.iter().rev().find(|i| i.state == ItemState::Queued))
    }

    /// `--demo`: which scripted step is showing, and how far into it (seconds).
    fn demo_step(&self) -> Option<(usize, f32)> {
        let (t0, _) = self.demo?;
        let t = t0.elapsed().as_secs_f32();
        Some((((t / DEMO_STEP) as usize) % 8, t % DEMO_STEP))
    }

    fn demo_line(&self) -> Option<Line> {
        let (step, t) = self.demo_step()?;
        let l = |mood, text: &str, sub: &str| Some(Line { mood, text: text.into(), sub: sub.into() });
        match step {
            0 => l(Mood::Idle, "Listening", "try “open Gmail in Chrome”"),
            1 => {
                let words: Vec<&str> = "Draft an email to Ravi about tomorrow’s demo".split(' ').collect();
                let n = ((t / 0.28) as usize + 1).min(words.len());
                l(Mood::Hearing, &words[..n].join(" "), "")
            }
            2 => l(Mood::Thinking, "Draft an email to Ravi about tomorrow’s demo", ""),
            3 => l(Mood::Working, "Draft an email to Ravi", if t < 1.3 { "opening Gmail compose…" } else { "writing the email…" }),
            4 => l(Mood::Asking, "Send it to Ravi Kumar?", "say yes or no"),
            5 => l(Mood::Done, "Sent the email to Ravi", "2.4s · AI"),
            6 => l(Mood::Failed, "Book an Ola cab", "stopped: you moved the mouse"),
            _ => l(Mood::Paused, "Paused", if cfg!(target_os = "macos") { "click the character or press ⌃⌥Space" } else { "click the character or press Ctrl+Alt+Space" }),
        }
    }

    fn demo_tick(&mut self) {
        let Some((step, t)) = self.demo_step() else { return };
        let Some((_, last)) = self.demo.as_mut() else { return };
        if *last == step {
            return;
        }
        *last = step;
        let (intent, ok) = match step {
            5 => ("Draft an email to Ravi about tomorrow’s demo", true),
            6 => ("Book an Ola cab", false),
            0 if t < 1.0 => ("Set the volume to 30", true),
            _ => return,
        };
        let id = self.shared.id();
        self.push_item(id, intent.into(), Source::Voice, Some(380));
        if let Some(it) = self.items.front_mut() {
            it.state = if ok { ItemState::Done } else { ItemState::Failed };
            it.route = if ok { "plan" } else { "" };
            it.total_ms = Some(if ok { 2400 } else { 4100 });
            it.detail = if ok { String::new() } else { "Not done: you moved the mouse".into() };
            it.finished = Some(Instant::now());
        }
    }

    /// What to show now, most important first.
    fn line(&self) -> Line {
        if let Some(l) = self.demo_line() {
            return l;
        }
        let busy = self.shared.busy.load(Ordering::SeqCst);
        let paused = self.shared.paused.load(Ordering::SeqCst);
        if let Some((kind, text, at)) = &self.ask {
            let left = (if *kind == AskKind::Verify { 10 } else { 20 }) - at.elapsed().as_secs() as i64;
            return Line { mood: Mood::Asking, text: text.clone(), sub: format!("say yes or no · {}s", left.max(0)) };
        }
        let partial = self.meter.partial.lock().unwrap().clone();
        let talk = self.shared.talk.load(Ordering::Relaxed);
        let key = bj_platform::talk::key_name(self.settings.talk_key);
        if talk == agent::TALK_HOLD && !busy {
            return Line { mood: Mood::Hearing, text: if partial.is_empty() { "Listening…".into() } else { partial }, sub: format!("let go of {key} when you're done") };
        }
        if let Some(f) = self.shared.follow_up() {
            if !busy {
                let left = f.until.saturating_duration_since(Instant::now()).as_secs();
                let (text, sub) = if self.meter.speech.load(Ordering::Relaxed) && !partial.is_empty() {
                    (partial.clone(), "answering…".to_string())
                } else {
                    (f.question.clone(), format!("just say it, or type it · {left}s"))
                };
                return Line { mood: Mood::Hearing, text, sub };
            }
        }
        let key_only = self.settings.key_only && self.settings.talk_key != 0;
        if self.meter.speech.load(Ordering::Relaxed) && !paused && !busy && (!key_only || talk == agent::TALK_FREE) {
            return Line { mood: Mood::Hearing, text: if partial.is_empty() { "Listening…".into() } else { partial }, sub: String::new() };
        }
        if busy {
            if let Some(it) = self.current() {
                if self.stopping.is_some_and(|t| t.elapsed() < Duration::from_secs(4)) {
                    return Line { mood: Mood::Working, text: it.intent.clone(), sub: "stopping…".into() };
                }
                // A running clock first (the compact bar cuts the end off), then what it is doing
                // now, then the last thing it did: "4s · checking the screen… · did: click “Drafts”".
                let secs = it.started.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                let now = if !it.status.is_empty() {
                    let s = it.status.trim_end_matches('…').to_lowercase();
                    if it.step.is_empty() { format!("{s}…") } else { format!("{s}… · did: {}", it.step) }
                } else if it.step.is_empty() {
                    "getting ready…".to_string()
                } else {
                    format!("{}…", it.step)
                };
                let sub = if !it.plan.is_empty() && it.at > 0 {
                    format!("step {} of {}: {} · {now}", it.at, it.plan.len(), it.plan[it.at - 1])
                } else {
                    now
                };
                return Line { mood: Mood::Working, text: it.intent.clone(), sub: format!("{secs}s · {sub}") };
            }
        }

        if self.meter.thinking.load(Ordering::Relaxed) && !paused {
            return Line { mood: Mood::Thinking, text: if partial.is_empty() { "Understanding…".into() } else { partial }, sub: String::new() };
        }
        if let Some(it) = self.items.front() {
            if it.finished.is_some_and(|f| f.elapsed() < Duration::from_secs(5)) {
                let ok = it.state == ItemState::Done;
                let sub = if ok {
                    let t = it.total_ms.map(|m| format!("{:.1}s", m as f32 / 1000.0)).unwrap_or_default();
                    [t, route_label(it.route).to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
                } else {
                    it.detail.trim_start_matches("Not done: ").to_string()
                };
                return Line { mood: if ok { Mood::Done } else { Mood::Failed }, text: it.intent.clone(), sub };
            }
        }
        if let Some((msg, at)) = &self.toast {
            if at.elapsed() < Duration::from_secs(3) {
                return Line { mood: Mood::Idle, text: msg.clone(), sub: String::new() };
            }
        }
        if let Some((text, kind, at)) = &self.heard {
            if at.elapsed() < Duration::from_secs(3) && *kind == HeardKind::Ignored {
                return Line { mood: Mood::Idle, text: format!("“{}”", text.trim()), sub: "not a command".into() };
            }
            if at.elapsed() < Duration::from_secs(6) && *kind == HeardKind::Wake {
                return Line { mood: Mood::Hearing, text: "Yes?".into(), sub: "say the command".into() };
            }
        }
        if let Some(e) = &self.voice_error {
            return Line { mood: Mood::Problem, text: "Voice is off".into(), sub: short(e, 70) };
        }
        if paused {
            return Line { mood: Mood::Paused, text: "Paused".into(), sub: "nothing I hear does anything until you resume".into() };
        }
        if self.meter.dead.load(Ordering::Relaxed) {
            return Line { mood: Mood::Problem, text: "Microphone is silent".into(), sub: "muted, or held by another app".into() };
        }
        if self.voice.is_none() {
            return Line { mood: Mood::Thinking, text: "Starting…".into(), sub: "loading speech model".into() };
        }
        if talk == agent::TALK_FREE {
            return Line { mood: Mood::Idle, text: "Hands-free".into(), sub: if self.settings.talk_key == 0 { "just talk · everything you say is a command".into() } else { format!("just talk · double-press {key} to stop") } };
        }
        if key_only {
            return Line { mood: Mood::Idle, text: format!("Hold {key} to talk"), sub: "double-press for hands-free".into() };
        }
        let text = if self.settings.wake { "Say “Bungee, …”" } else { "Listening" };
        let sub = if self.settings.talk_key != 0 { format!("or hold {key} · try “open Gmail in Chrome”") } else { "try “open Gmail in Chrome”".into() };
        Line { mood: Mood::Idle, text: text.into(), sub }
    }

    fn pose(m: Mood) -> Pose {
        match m {
            Mood::Idle => Pose::Idle,
            Mood::Hearing => Pose::Hearing,
            Mood::Thinking => Pose::Thinking,
            Mood::Working => Pose::Working,
            Mood::Asking => Pose::Asking,
            Mood::Done => Pose::Done,
            Mood::Failed | Mood::Problem => Pose::Failed,
            Mood::Paused => Pose::Paused,
        }
    }

    /// Short state word above the caption.
    fn status_word(&self, m: Mood) -> &'static str {
        match m {
            Mood::Idle if self.settings.wake => "SAY “BUNGEE”",
            Mood::Idle => "LISTENING",
            Mood::Hearing => "HEARING YOU",
            Mood::Thinking => "THINKING",
            Mood::Working => "ON IT",
            Mood::Asking => "YOUR CALL",
            Mood::Done => "DONE",
            Mood::Failed => "DIDN’T WORK",
            Mood::Problem => "NEEDS A LOOK",
            Mood::Paused => "PAUSED",
        }
    }

    /// The field's colour for each state: teal while it listens, amber while it works, ink when
    /// it needs you, coral when something went wrong, grey while paused.
    fn field_color(&self, m: Mood) -> Color32 {
        let t = &self.theme;
        match m {
            Mood::Idle | Mood::Hearing | Mood::Done => t.teal,
            Mood::Thinking => ui::mix(t.teal, Color32::WHITE, 0.32),
            Mood::Working => t.amber,
            Mood::Asking => t.ink,
            Mood::Failed | Mood::Problem => t.coral,
            Mood::Paused => t.slate,
        }
    }

    /// The pill's (fill, text, character) colours for each state.
    fn pill_colors(&self, m: Mood) -> (Color32, Color32, Color32) {
        let t = &self.theme;
        match m {
            Mood::Hearing => (t.teal, t.ink, t.ink),
            Mood::Thinking => (ui::mix(t.teal, Color32::WHITE, 0.62), t.ink, t.teal_ink),
            Mood::Working => (Color32::WHITE, t.ink, Color32::from_rgb(222, 150, 20)),
            Mood::Asking => (t.ink, t.paper_on_ink, t.teal),
            Mood::Failed | Mood::Problem => (Color32::from_rgb(253, 231, 225), t.ink, t.red_ink),
            Mood::Paused => (Color32::from_rgb(230, 236, 234), t.muted, t.faint),
            Mood::Idle | Mood::Done => (Color32::WHITE, t.ink, t.teal_ink),
        }
    }

    fn actions(m: Mood) -> &'static [Act] {
        match m {
            Mood::Asking => &[Act::Yes, Act::No],
            Mood::Working => &[Act::Stop],
            // Pause / listen / hands-free is the switch (window) or the microphone (pill).
            Mood::Idle | Mood::Done | Mood::Paused => &[],
            _ => &[],
        }
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Yes | Act::No => {
                self.shared.answer(a == Act::Yes);
                self.ask = None;
            }
            Act::Stop => {
                agent::stop_current();
                self.stopping = Some(Instant::now());
            }
        }
    }

    /// A new generation on each state change (text crossfade, buttons popping in, the
    /// character's gesture), not on every caption word.
    fn track(&mut self, ctx: &egui::Context, line: &Line) {
        if self.shown.as_ref().is_none_or(|s| s.mood != line.mood) {
            self.prev = self.shown.take();
            self.mood_since = Instant::now();
            motion::set(ctx, kid("line-in"), 0.0);
            motion::set(ctx, kid("line-out"), 1.0);
            for i in 0..3 {
                motion::set(ctx, kid(("act", i, line.mood as u8)), 0.0);
            }
            match line.mood {
                Mood::Done => motion::kick(ctx, kid("pill-y"), 150.0),
                Mood::Failed | Mood::Problem => motion::kick(ctx, kid("shake"), -420.0),
                _ => {}
            }
        }
        self.shown = Some(line.clone());
    }

    fn step_mascot(&mut self, ctx: &egui::Context, mood: Mood) {
        let now = ctx.input(|i| i.time);
        let look = match (self.mascot_at, ctx.pointer_hover_pos()) {
            (Some(c), Some(p)) => Some((p - c) / 260.0),
            _ => None,
        };
        let (moving, due) = self.mascot.update(now, motion::dt(ctx), Self::pose(mood), self.levels.make_contiguous(), look, motion::reduced(ctx));
        self.mascot_due = if moving {
            ctx.request_repaint();
            None
        } else {
            Some(due)
        };
    }

    /// Text hand-over on a state change: the old line lifts away and is gone within ~60 ms,
    /// then the new one rises in (a beat later, so the two never sit on top of each other).
    fn line_springs(&self, ctx: &egui::Context) -> (f32, f32) {
        let go = self.mood_since.elapsed() > Duration::from_millis(90);
        if !go {
            ctx.request_repaint();
        }
        let k_in = motion::animate(ctx, kid("line-in"), if go { 1.0 } else { 0.0 }, Feel::BOUNCY);
        let out = motion::animate(ctx, kid("line-out"), 0.0, Feel::SNAPPY);
        (k_in, motion::clamp01((out - 0.4) / 0.6))
    }

    /// Clicking the character: while paused it wakes up (listening again), otherwise it reacts.
    fn poke_or_wake(&mut self) {
        if self.shared.paused.load(Ordering::SeqCst) {
            self.toggle_pause();
        } else {
            self.mascot.poke();
        }
    }

    /// Button pop-in: each one a little after the one before, after a state change.
    fn appear(&self, ctx: &egui::Context, i: usize) -> f32 {
        let started = self.mood_since.elapsed().as_secs_f32() > 0.05 + i as f32 * 0.07;
        if !started {
            ctx.request_repaint();
        }
        motion::animate(ctx, kid(("act", i, self.shown.as_ref().map(|l| l.mood as u8).unwrap_or(0))), if started { 1.0 } else { 0.0 }, Feel::BOUNCY)
    }

    // ---------------------------------------------------------------- the pill

    fn bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = self.theme.clone();
        let line = self.line();
        self.track(&ctx, &line);
        self.step_mascot(&ctx, line.mood);
        let (fill_t, ink_t, mark_t) = self.pill_colors(line.mood);
        let fill = motion::color(&ctx, kid("pill-fill"), fill_t, Feel::SMOOTH);
        let ink = motion::color(&ctx, kid("pill-ink"), ink_t, Feel::SMOOTH);
        let mark = motion::color(&ctx, kid("pill-mark"), mark_t, Feel::SMOOTH);
        let bad = matches!(line.mood, Mood::Failed | Mood::Problem);
        let sub_col = if bad { t.red_ink } else { ui::alpha(ink, 0.6) };

        // Width follows the text; the first time it unfurls from a circle.
        let main_font = ui::semi(14.5);
        let sub_font = ui::body(13.0);
        let main_w = ui.painter().layout_no_wrap(line.text.clone(), main_font.clone(), ink).size().x;
        let sub_w = if line.sub.is_empty() { 0.0 } else { 10.0 + ui.painter().layout_no_wrap(line.sub.clone(), sub_font.clone(), ink).size().x };
        let acts = Self::actions(line.mood);
        let acts_w: f32 = acts.iter().map(|a| ui::button_w(ui, a.label()) + 6.0).sum();
        let chrome = 12.0 + 34.0 + 10.0 + 12.0 + 30.0 + 30.0 + 30.0;
        let want = (chrome + main_w + sub_w + acts_w).clamp(PILL_MIN, PILL_MAX);
        let w = motion::animate_from(&ctx, kid("pill-w"), PILL_H, want, Feel { stiffness: 260.0, damping: 24.0 });
        self.fit_window(&ctx, w, want);

        let full = ui.max_rect();
        let dy = motion::animate(&ctx, kid("pill-y"), 0.0, Feel::ELASTIC).clamp(-(MARGIN - 1.0), MARGIN - 1.0);
        let pill = Rect::from_center_size(full.center() + Vec2::new(0.0, dy), Vec2::new(w.min(full.width() - 2.0 * MARGIN), PILL_H));
        self.set_region(&ctx, Some(pill));
        let radius = CornerRadius::same((PILL_H / 2.0) as u8);
        let painter = ui.painter().clone();
        painter.rect(pill, radius, fill, Stroke::new(1.0, ui::alpha(t.ink, 0.13)), egui::StrokeKind::Inside);

        // Drag anywhere on the pill; double-click opens the window.
        let drag = ui.interact(pill, kid("pill-drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            self.center_x = None;
        }
        if drag.double_clicked() {
            self.set_compact(&ctx, false);
            return;
        }
        let inside = ctx.pointer_hover_pos().is_some_and(|p| pill.contains(p));
        let hov = motion::animate(&ctx, kid("pill-hover"), if inside { 1.0 } else { 0.0 }, Feel::SNAPPY);
        let shake = motion::animate(&ctx, kid("shake"), 0.0, Feel::SHAKE);
        let p = painter.with_clip_rect(pill.shrink(1.0));

        // The character (click: poke it).
        let mrect = Rect::from_center_size(Pos2::new(pill.left() + 12.0 + 17.0 + shake, pill.center().y), Vec2::new(34.0, 24.0));
        self.mascot_at = Some(mrect.center());
        self.mascot.paint(&p, mrect, mark, 1.35);
        let mresp = ui.interact(mrect.expand(4.0), kid("pill-mascot"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if mresp.clicked() {
            self.poke_or_wake();
            ctx.request_repaint();
        }

        // Open-the-window button: shows on hover.
        let ex = Rect::from_center_size(Pos2::new(pill.right() - 24.0, pill.center().y), Vec2::splat(28.0));
        let exr = ui.interact(ex, kid("pill-expand"), Sense::click()).on_hover_text("Open the window");
        let (eh, ep) = ui::hover_press(&ctx, kid("pill-expand-hp"), &exr);
        if hov > 0.01 {
            if eh > 0.01 {
                p.circle_filled(ex.center(), 14.0 * (1.0 - 0.06 * ep), ui::alpha(ink, 0.08 * eh));
            }
            ui::glyph(&p, ex.center() + Vec2::new(0.0, 2.0 * (1.0 - hov)), icon::EXPAND, 12.0, ui::alpha(ink, hov * (0.6 + 0.4 * eh)));
        }
        if exr.clicked() {
            self.set_compact(&ctx, false);
            return;
        }

        // Microphone: always there; click to pause or resume listening.
        let paused = self.shared.paused.load(Ordering::SeqCst);
        let mc = Rect::from_center_size(Pos2::new(pill.right() - 54.0, pill.center().y), Vec2::splat(28.0));
        let mcr = ui.interact(mc, kid("pill-mic"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let mcr = mcr.on_hover_text(if paused { "Resume listening" } else { "Pause listening" });
        let (mh, mp) = ui::hover_press(&ctx, kid("pill-mic-hp"), &mcr);
        if mh > 0.01 || paused {
            p.circle_filled(mc.center(), 13.0 * (1.0 - 0.08 * mp), ui::alpha(ink, if paused { 0.10 } else { 0.08 * mh }));
        }
        let mic_col = if paused { ui::alpha(ink, 0.85) } else { ui::alpha(ink, 0.45 + 0.45 * mh) };
        ui::mic(&p, mc.center(), 14.0, mic_col, paused);
        if mcr.clicked() {
            self.toggle_pause();
        }

        // Hands-free: always there; on, every sentence is a command.
        let free = self.shared.hands_free() && !paused;
        let hc = Rect::from_center_size(Pos2::new(pill.right() - 84.0, pill.center().y), Vec2::splat(28.0));
        let hcr = ui.interact(hc, kid("pill-free"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hcr = hcr.on_hover_text(if free { "Hands-free is on: everything you say is a command. Click to turn off." } else { "Hands-free: every sentence is a command, no wake word or key" });
        let (hh, hp) = ui::hover_press(&ctx, kid("pill-free-hp"), &hcr);
        if free {
            p.circle_filled(hc.center(), 13.0 * (1.0 - 0.08 * hp), t.teal);
        } else if hh > 0.01 {
            p.circle_filled(hc.center(), 13.0 * (1.0 - 0.08 * hp), ui::alpha(ink, 0.08 * hh));
        }
        let hcol = if free { t.ink } else { ui::alpha(ink, 0.45 + 0.45 * hh) };
        ui::waves(&p, hc.center(), 14.0, hcol);
        if hcr.clicked() {
            self.set_listen_mode(if free { 1 } else { 2 });
        }

        // Actions, right to left before the hands-free, microphone and expand slots.
        let mut x = pill.right() - 12.0 - 90.0;
        let mut chosen = None;
        for (i, a) in acts.iter().enumerate().rev() {
            let bw = ui::button_w(ui, a.label());
            let r = Rect::from_min_size(Pos2::new(x - bw, pill.center().y - 15.0), Vec2::new(bw, 30.0));
            x -= bw + 6.0;
            let k = self.appear(&ctx, i);
            let style = match (line.mood, a) {
                (Mood::Asking, Act::Yes) => ui::Btn::Teal,
                (Mood::Asking, _) => ui::Btn::OnField(t.paper_on_ink),
                _ => ui::Btn::Ghost,
            };
            if ui::button_at(ui, r, a.label(), style, &t, &format!("pill-{}", a.label()), k).clicked() {
                chosen = Some(*a);
            }
        }
        if let Some(a) = chosen {
            self.act(a);
        }

        // Text: live captions rise word by word; other states crossfade with a small rise.
        let left = mrect.right() + 10.0 - shake;
        let clip = Rect::from_min_max(Pos2::new(left, pill.top()), Pos2::new(x, pill.bottom()));
        let tp = painter.with_clip_rect(clip.intersect(pill));
        let (k_in, k_out) = self.line_springs(&ctx);
        if let Some(prev) = &self.prev {
            if k_out > 0.01 {
                draw_line(&tp, prev, Pos2::new(left + shake, pill.center().y - 9.0 * (1.0 - k_out)), k_out, &main_font, &sub_font, clip.width(), ink, sub_col);
            }
        }
        if line.mood == Mood::Hearing {
            let ui2 = ui.new_child(egui::UiBuilder::new().max_rect(clip));
            let lh = main_font.size * 1.12;
            // Lay out at the width the pill is growing to, so words don't re-wrap mid-growth;
            // the clip reveals them as it opens. Past the widest pill, the newest line shows.
            let text_w = main_w.min(PILL_MAX - chrome - acts_w) + 4.0;
            ui::rising_words(&ui2, "pill", Pos2::new(left + shake, pill.center().y - lh / 2.0), text_w, &line.text, &main_font, 0.0, ui::alpha(ink, k_in.min(1.0)), 1);
        } else {
            draw_line(&tp, &line, Pos2::new(left + shake, pill.center().y + 9.0 * (1.0 - k_in)), k_in, &main_font, &sub_font, clip.width(), ink, sub_col);
        }
        let tip = if line.sub.is_empty() { line.text.clone() } else { format!("{}\n{}", line.text, line.sub) };
        drag.on_hover_text(tip);
    }

    /// Keep the OS window just wide enough for the pill, centred where the user left it: it grows
    /// at once (with headroom) and shrinks only after the pill has settled.
    fn fit_window(&mut self, ctx: &egui::Context, w: f32, want: f32) {
        let need = w.max(want).min(PILL_MAX) + 2.0 * MARGIN;
        let grow = need > self.win_w + 0.5;
        let settled = (w - want).abs() < 0.5;
        let shrink = settled && need < self.win_w - 40.0;
        if !(grow || shrink) {
            return;
        }
        let Some(outer) = ctx.input(|i| i.viewport().outer_rect) else { return };
        let cx = *self.center_x.get_or_insert(outer.center().x);
        let new_w = if grow { (need + 24.0).min(PILL_MAX + 2.0 * MARGIN) } else { need };
        self.win_w = new_w;
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(new_w, PILL_H + 2.0 * MARGIN)));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new((cx - new_w / 2.0).round(), outer.top())));
    }

    /// Clip the bar's window to the capsule, so nothing at all is drawn around it (no box, no
    /// shadow halo on any wallpaper). `None` for the full window.
    #[cfg(windows)]
    fn set_region(&mut self, ctx: &egui::Context, shape: Option<Rect>) {
        let ppp = ctx.pixels_per_point();
        let want = shape.map(|r| {
            let r = r.expand(0.5);
            [(r.left() * ppp).floor() as i32, (r.top() * ppp).floor() as i32, (r.right() * ppp).ceil() as i32, (r.bottom() * ppp).ceil() as i32, (r.height() * ppp).round() as i32]
        });
        if self.region == want {
            return;
        }
        let Some(h) = self.hwnd else { return };
        self.region = want;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
        unsafe {
            let hwnd = HWND(h as *mut _);
            match want {
                // The system owns the region after SetWindowRgn succeeds.
                Some([l, t, r, b, d]) => {
                    let rgn = CreateRoundRectRgn(l, t, r + 1, b + 1, d + 1, d + 1);
                    SetWindowRgn(hwnd, Some(rgn), true);
                }
                None => {
                    SetWindowRgn(hwnd, None, true);
                }
            }
        }
    }
    #[cfg(not(windows))]
    fn set_region(&mut self, _ctx: &egui::Context, _shape: Option<Rect>) {}

    // ---------------------------------------------------------------- the full window

    fn go(&mut self, ctx: &egui::Context, p: Page) {
        if p == self.page {
            return;
        }
        let dir = (p as i32 - self.page as i32).signum() as f32;
        motion::set(ctx, kid("page-x"), 40.0 * dir);
        motion::set(ctx, kid("page-a"), 0.0);
        self.page = p;
        self.page_fresh = true;
        if p == Page::Usage {
            self.usage = None;
        }
    }

    fn full(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = self.theme.clone();
        self.set_region(&ctx, None);
        ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, t.ground);
        // A maximized frameless window hangs a few pixels past the screen edges: keep the UI inside.
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let rect = match (maximized, self.hwnd) {
            (true, Some(h)) => {
                let [l, tp, r, b] = maximized_overhang(h);
                let ppp = ctx.pixels_per_point();
                let m = ui.max_rect();
                Rect::from_min_max(m.min + Vec2::new(l, tp) / ppp, m.max - Vec2::new(r, b) / ppp)
            }
            _ => ui.max_rect(),
        };
        let line = self.line();
        self.track(&ctx, &line);
        self.step_mascot(&ctx, line.mood);
        let fresh = std::mem::take(&mut self.page_fresh);

        // The field: tall on Now, a band on the other pages; its colour is the state.
        let big_h = (rect.height() * 0.48).clamp(280.0, 440.0);
        let small_h = 128.0;
        let fh = motion::animate(&ctx, kid("field-h"), if self.page == Page::Now { big_h } else { small_h }, Feel { stiffness: 230.0, damping: 25.0 });
        let k = ((fh - small_h) / (big_h - small_h)).clamp(0.0, 1.0);
        let field = Rect::from_min_size(rect.min, Vec2::new(rect.width(), fh.max(TOP_H)));
        let fill_t = self.field_color(line.mood);
        let fill = motion::color(&ctx, kid("field-fill"), fill_t, Feel::SMOOTH);
        let ink = motion::color(&ctx, kid("field-ink"), if ui::luma(fill_t) < 0.4 { t.paper_on_ink } else { t.ink }, Feel::SMOOTH);
        let painter = ui.painter().clone();
        painter.rect_filled(field, CornerRadius::ZERO, fill);
        let fp = painter.with_clip_rect(field);

        // Title strip: drag to move, double-click to maximize (added first, so widgets on it win).
        let strip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - CAPTION_W * 3.0, rect.top() + TOP_H));
        let sr = ui.interact(strip, kid("title-strip"), Sense::click_and_drag());
        if sr.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if sr.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }

        // Top row: tile (the character in the field colour), name, tabs.
        let tile = Rect::from_min_size(Pos2::new(rect.left() + 26.0, rect.top() + 15.0), Vec2::splat(24.0));
        fp.rect_filled(tile, CornerRadius::same(7), ink);
        mascot::Mascot::paint_still(&fp, tile.shrink(4.0), fill, 1.4);
        let name = fp.text(Pos2::new(tile.right() + 10.0, tile.center().y), egui::Align2::LEFT_CENTER, "bungeejump", ui::semi(15.0), ink);
        if let Some(i) = ui::tabs(ui, Pos2::new(name.right() + 30.0, tile.center().y), &["Now", "History", "Usage", "Settings"], self.page as usize, ink) {
            self.go(&ctx, [Page::Now, Page::History, Page::Usage, Page::Settings][i]);
        }

        // The character: big on Now, small on the band; it glances at the pointer, click pokes it.
        let mw = (rect.width() * 0.27).clamp(170.0, 270.0);
        let big_m = Rect::from_center_size(Pos2::new(field.right() - 50.0 - mw / 2.0, field.top() + TOP_H + (fh - TOP_H) * 0.5 - 4.0), Vec2::new(mw, mw * 0.68));
        let small_m = Rect::from_center_size(Pos2::new(field.right() - 110.0, field.top() + TOP_H + (small_h - TOP_H) * 0.5 - 2.0), Vec2::new(64.0, 44.0));
        let mrect = lerp_rect(small_m, big_m, k);
        self.mascot_at = Some(mrect.center());
        self.mascot.paint(&fp, mrect, ink, 1.0 + 0.3 * (1.0 - k));
        if ui.interact(mrect, kid("field-mascot"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.poke_or_wake();
            ctx.request_repaint();
        }

        // Status, caption and actions.
        let left = field.left() + 34.0;
        let shake = motion::animate(&ctx, kid("shake"), 0.0, Feel::SHAKE);
        let (k_in, k_out) = self.line_springs(&ctx);
        let acts = Self::actions(line.mood);
        let bad = matches!(line.mood, Mood::Failed | Mood::Problem);
        let sub_col = ui::alpha(ink, 0.68);
        let mut chosen = None;
        if k > 0.01 {
            let text_w = (mrect.left() - 48.0 - left).max(220.0);
            let cap_font = ui::semi(if rect.width() < 820.0 { 36.0 } else { 44.0 });
            let lh = cap_font.size * 1.12;
            let rows = painter.layout(line.text.clone(), cap_font.clone(), ink, text_w).rows.len().clamp(1, 3);
            let sub_h = if line.sub.is_empty() { 0.0 } else { 28.0 };
            let acts_h = 54.0; // the listening switch is always on this row
            let bottom = field.bottom() - 30.0;
            let cap_top = bottom - acts_h - sub_h - rows as f32 * lh;
            let a = k * k;
            let y_shift = 24.0 * (1.0 - k);
            // Status word with a dot that breathes with your voice.
            let lvl = self.levels.back().copied().unwrap_or(0.0);
            let st = Pos2::new(left + shake, cap_top - 22.0 + y_shift);
            fp.circle_filled(st + Vec2::new(3.5, 0.0), 3.5 + if line.mood == Mood::Hearing { 2.5 * lvl } else { 0.0 }, ui::alpha(ink, a));
            let sresp = fp.text(st + Vec2::new(14.0, 0.0), egui::Align2::LEFT_CENTER, self.status_word(line.mood), ui::mono_font(12.0), ui::alpha(ink, 0.8 * a));
            let pr = ui.interact(sresp.expand(6.0), kid("status-pause"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let pr = pr.on_hover_text(if self.shared.paused.load(Ordering::SeqCst) { "Resume listening" } else { "Pause listening" });
            if pr.clicked() {
                self.toggle_pause();
            }
            // Caption.
            let cap_clip = fp.with_clip_rect(Rect::from_min_max(Pos2::new(left - 4.0, field.top() + TOP_H), Pos2::new(left + text_w + 8.0, field.bottom())));
            let tracking = -cap_font.size * 0.03;
            if let Some(prev) = &self.prev {
                if k_out > 0.01 {
                    let g = layout_wrapped(&painter, &prev.text, &cap_font, tracking, text_w, 3);
                    cap_clip.galley_with_override_text_color(Pos2::new(left, cap_top - 16.0 * (1.0 - k_out) + y_shift), g, ui::alpha(ink, k_out * a));
                }
            }
            if line.mood == Mood::Hearing {
                let ui2 = ui.new_child(egui::UiBuilder::new().max_rect(field));
                ui::rising_words(&ui2, "field", Pos2::new(left + shake, cap_top + y_shift), text_w, &line.text, &cap_font, tracking, ui::alpha(ink, a * k_in.min(1.0)), 3);
            } else {
                let g = layout_wrapped(&painter, &line.text, &cap_font, tracking, text_w, 3);
                cap_clip.galley_with_override_text_color(Pos2::new(left + shake, cap_top + 18.0 * (1.0 - k_in) + y_shift), g, ui::alpha(ink, a * k_in.clamp(0.0, 1.0)));
            }
            if !line.sub.is_empty() {
                let y = cap_top + rows as f32 * lh + 6.0 + 10.0 * (1.0 - k_in) + y_shift;
                let col = if bad { ui::mix(ink, t.red_ink, 0.6) } else { sub_col };
                let g = painter.layout(line.sub.clone(), ui::body(16.0), col, text_w);
                cap_clip.galley_with_override_text_color(Pos2::new(left + shake, y), g, ui::alpha(col, a * k_in.clamp(0.0, 1.0)));
            }
            // Actions.
            let mut x = left;
            for (i, act) in acts.iter().enumerate() {
                let bw = ui::button_w(ui, act.label()) + 8.0;
                let r = Rect::from_min_size(Pos2::new(x, bottom - 36.0 + y_shift), Vec2::new(bw, 36.0));
                x += bw + 8.0;
                let style = match (line.mood, act) {
                    (Mood::Asking, Act::Yes) => ui::Btn::Teal,
                    _ => ui::Btn::OnField(ink),
                };
                if ui::button_at(ui, r, act.label(), style, &t, &format!("field-{}", act.label()), self.appear(&ctx, i) * a).clicked() {
                    chosen = Some(*act);
                }
            }
            // Listening switch: always there (Paused · Listening · Hands-free).
            if a > 0.05 {
                let mut m = self.listen_mode();
                let y = bottom - 36.0;
                let (_, changed) = ui::switch_at(ui, Pos2::new(x, y + y_shift), &mut m, &LISTEN_MODES, ink, &t, "field-listen", a);
                if changed {
                    self.set_listen_mode(m);
                }
            }
        }
        if k < 0.99 {
            // The band: one line, the status word and the caption, actions beside the character.
            let a = (1.0 - k) * (1.0 - k);
            let cy = field.top() + TOP_H + (small_h - TOP_H) * 0.5 - 2.0;
            let st = fp.text(Pos2::new(left, cy), egui::Align2::LEFT_CENTER, self.status_word(line.mood), ui::mono_font(11.5), ui::alpha(ink, 0.75 * a));
            let mut x = mrect.left() - 22.0;
            for (i, act) in acts.iter().enumerate().rev() {
                let bw = ui::button_w(ui, act.label());
                let r = Rect::from_min_size(Pos2::new(x - bw, cy - 16.0), Vec2::new(bw, 32.0));
                x -= bw + 8.0;
                let style = match (line.mood, act) {
                    (Mood::Asking, Act::Yes) => ui::Btn::Teal,
                    _ => ui::Btn::OnField(ink),
                };
                if ui::button_at(ui, r, act.label(), style, &t, &format!("band-{}", act.label()), self.appear(&ctx, i) * a).clicked() {
                    chosen = Some(*act);
                }
            }
            // Listening switch, left of the actions.
            let mut m = self.listen_mode();
            let sw = ui::switch_w(ui, &LISTEN_MODES);
            let (_, changed) = ui::switch_at(ui, Pos2::new(x - sw, cy - 16.0), &mut m, &LISTEN_MODES, ink, &t, "band-listen", a);
            if changed {
                self.set_listen_mode(m);
            }
            x -= sw + 8.0;
            let tl = st.right() + 16.0;
            let clip = Rect::from_min_max(Pos2::new(tl, field.top() + TOP_H), Pos2::new(x - 8.0, field.bottom()));
            draw_line(&fp.with_clip_rect(clip), &line, Pos2::new(tl + shake, cy + 8.0 * (1.0 - k_in)), a * k_in.clamp(0.0, 1.0), &ui::semi(17.0), &ui::body(14.0), clip.width(), ink, sub_col);
        }
        if let Some(a) = chosen {
            self.act(a);
        }

        // Paper: the page, sliding in from the side it came from.
        let mut content = Rect::from_min_max(Pos2::new(rect.left(), field.bottom()), rect.max).shrink2(Vec2::new(34.0, 0.0));
        content.min.y += 22.0;
        content.max.y -= 22.0;
        if content.width() > 1100.0 {
            let x = content.center().x;
            content = Rect::from_min_max(Pos2::new(x - 550.0, content.top()), Pos2::new(x + 550.0, content.bottom()));
        }
        let px = motion::animate(&ctx, kid("page-x"), 0.0, Feel::SMOOTH);
        let pa = motion::animate(&ctx, kid("page-a"), 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        if content.height() > 40.0 {
            ui.scope_builder(egui::UiBuilder::new().max_rect(content.translate(Vec2::new(px, 0.0))), |ui| {
                ui.set_clip_rect(Rect::from_min_max(Pos2::new(rect.left(), field.bottom()), rect.max));
                ui.multiply_opacity(pa);
                match self.page {
                    Page::Now => self.now_page(ui, fresh),
                    Page::History => self.history_page(ui),
                    Page::Usage => self.usage_page(ui, fresh),
                    Page::Settings => self.settings_page(ui, fresh),
                }
            });
        }

        // Toast: an ink capsule that rises from the bottom.
        if let Some((msg, at)) = &self.toast {
            let age = at.elapsed().as_secs_f32();
            if age < 3.2 {
                let k = motion::animate_from(&ctx, kid(("toast", self.toast_gen)), 0.0, if age < 2.8 { 1.0 } else { 0.0 }, Feel::BOUNCY);
                if age > 2.8 {
                    ctx.request_repaint();
                }
                let g = painter.layout_no_wrap(msg.clone(), ui::body(14.0), t.paper_on_ink);
                let center = Pos2::new(rect.center().x, rect.bottom() - 40.0 + 16.0 * (1.0 - k));
                let r = Rect::from_center_size(center, g.size() + Vec2::new(36.0, 20.0));
                let a = k.clamp(0.0, 1.0);
                painter.rect_filled(r, CornerRadius::same((r.height() / 2.0) as u8), ui::alpha(t.ink, a));
                painter.galley_with_override_text_color(r.center() - g.size() / 2.0, g, ui::alpha(t.paper_on_ink, a));
            }
        }

        self.window_chrome(ui, rect, maximized, ink);
    }

    /// Minimize / maximize / close drawn in the app, and resize edges (the window has no Windows frame).
    fn window_chrome(&mut self, ui: &mut egui::Ui, rect: Rect, maximized: bool, ink: Color32) {
        let ctx = ui.ctx().clone();
        let top_right = Pos2::new(rect.right(), rect.top());
        let buttons = [
            (icon::MINIMIZE, "Minimize", false),
            (if maximized { icon::RESTORE } else { icon::MAXIMIZE }, if maximized { "Restore" } else { "Maximize" }, false),
            (icon::CLOSE, "Close (keeps listening in the bar)", true),
        ];
        for (i, (g, tip, danger)) in buttons.into_iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(top_right.x - CAPTION_W * (3 - i) as f32, top_right.y), Vec2::new(CAPTION_W, 40.0));
            if ui::caption_button(ui, r, g, danger, ink, ["min", "max", "close"][i]).on_hover_text(tip).clicked() {
                match i {
                    0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized)),
                    _ => self.set_compact(&ctx, true),
                }
            }
        }
        if maximized {
            return;
        }
        use egui::viewport::ResizeDirection as D;
        let (e, c) = (5.0, 12.0);
        let zones = [
            (Rect::from_min_max(rect.min, Pos2::new(rect.left() + c, rect.top() + c)), D::NorthWest, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(Pos2::new(rect.right() - c, rect.bottom() - c), rect.max), D::SouthEast, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(Pos2::new(rect.right() - e, rect.top()), Pos2::new(rect.right(), rect.top() + e)), D::NorthEast, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - c), Pos2::new(rect.left() + c, rect.bottom())), D::SouthWest, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(rect.left() + c, rect.top()), Pos2::new(rect.right() - CAPTION_W * 3.0, rect.top() + e)), D::North, egui::CursorIcon::ResizeVertical),
            (Rect::from_min_max(Pos2::new(rect.left() + c, rect.bottom() - e), Pos2::new(rect.right() - c, rect.bottom())), D::South, egui::CursorIcon::ResizeVertical),
            (Rect::from_min_max(Pos2::new(rect.left(), rect.top() + c), Pos2::new(rect.left() + e, rect.bottom() - c)), D::West, egui::CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(Pos2::new(rect.right() - e, rect.top() + 40.0), Pos2::new(rect.right(), rect.bottom() - c)), D::East, egui::CursorIcon::ResizeHorizontal),
        ];
        let pressed = ctx.input(|i| i.pointer.primary_pressed());
        for (n, (r, dir, cursor)) in zones.into_iter().enumerate() {
            let resp = ui.interact(r, kid(("resize", n)), Sense::drag()).on_hover_cursor(cursor);
            if pressed && resp.hovered() {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    // ---------------------------------------------------------------- pages

    fn today_usage(&mut self) -> bj_exec::usage::Summary {
        if self.usage.as_ref().is_none_or(|(_, at)| at.elapsed() > Duration::from_secs(15)) {
            self.usage = Some((bj_exec::usage::summary(), Instant::now()));
        }
        self.usage.as_ref().map(|u| u.0.clone()).unwrap_or_default()
    }

    /// Now: recent requests, today's numbers, things to try, and the command box.
    fn now_page(&mut self, ui: &mut egui::Ui, fresh: bool) {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let area = ui.max_rect();
        let cmd = Rect::from_min_max(Pos2::new(area.left(), area.bottom() - 46.0), area.max);
        let cols = Rect::from_min_max(area.min, Pos2::new(area.right(), cmd.top() - 18.0));
        let p = ui.painter().clone();
        let cw = cols.width() / 3.0;
        let col = |i: usize| Rect::from_min_max(Pos2::new(cols.left() + cw * i as f32 + if i > 0 { 24.0 } else { 0.0 }, cols.top()), Pos2::new(cols.left() + cw * (i + 1) as f32 - 12.0, cols.bottom()));
        for i in 1..3 {
            p.vline(cols.left() + cw * i as f32, cols.top()..=cols.bottom(), Stroke::new(1.0, t.line));
        }
        let caps = |r: Rect, s: &str| {
            p.text(r.left_top(), egui::Align2::LEFT_TOP, s, ui::mono_font(11.0), t.faint);
        };

        // Recent.
        let c0 = col(0);
        caps(c0, "RECENT");
        let rows = (((c0.height() - 26.0) / 46.0).floor() as usize).max(1);
        if self.items.is_empty() {
            p.text(c0.left_top() + Vec2::new(0.0, 30.0), egui::Align2::LEFT_TOP, "Nothing yet", ui::semi(14.5), t.ink);
            p.text(c0.left_top() + Vec2::new(0.0, 50.0), egui::Align2::LEFT_TOP, "What you ask shows up here.", ui::body(12.5), t.muted);
        }
        for (i, it) in self.items.iter().take(rows).enumerate() {
            let slot = kid(("recent", it.id % 32));
            let target = c0.top() + 26.0 + i as f32 * 46.0;
            if ui::slot_changed(&ctx, slot.with("id"), it.id) {
                motion::set(&ctx, slot.with("y"), target - 16.0);
                motion::set(&ctx, slot.with("in"), 0.0);
            }
            let y = motion::animate(&ctx, slot.with("y"), target, Feel::BOUNCY);
            let a = motion::animate(&ctx, slot.with("in"), 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
            let dot = match it.state {
                ItemState::Done => t.teal_ink,
                ItemState::Failed => t.red_ink,
                ItemState::Working => t.amber,
                ItemState::Queued => t.faint,
            };
            let pulse = if it.state == ItemState::Working { 1.0 + 0.35 * ((ctx.input(|i| i.time) * 6.0).sin() as f32) } else { 1.0 };
            p.circle_filled(Pos2::new(c0.left() + 4.0, y + 10.0), 3.5 * pulse, ui::alpha(dot, a));
            let clip = p.with_clip_rect(c0);
            let title = clip.layout(it.intent.clone(), ui::semi(14.5), t.ink, c0.width() - 18.0);
            let title = if title.rows.len() > 1 { clip.layout_no_wrap(short(&it.intent, 34), ui::semi(14.5), t.ink) } else { title };
            clip.galley_with_override_text_color(Pos2::new(c0.left() + 16.0, y), title, ui::alpha(t.ink, a));
            let mut m = vec![ago(it.created)];
            if !it.detail.is_empty() {
                m.push(short(it.detail.trim_start_matches("Not done: "), 30));
            } else if it.state == ItemState::Working && !it.step.is_empty() {
                m.push(short(&it.step, 30));
            } else {
                let x = meta(it);
                if !x.is_empty() {
                    m.push(x);
                }
            }
            clip.text(Pos2::new(c0.left() + 16.0, y + 20.0), egui::Align2::LEFT_TOP, m.join(" · "), ui::body(12.5), ui::alpha(if it.state == ItemState::Failed { t.red_ink } else { t.muted }, a));
        }
        if self.items.iter().any(|i| i.state == ItemState::Working) {
            ctx.request_repaint();
        }

        // Today.
        let c1 = col(1);
        caps(c1, "TODAY");
        let s = self.today_usage();
        let n = ui::count(&ctx, kid("n-cmds"), self.items.len() as f32, fresh).round();
        let big = p.text(c1.left_top() + Vec2::new(0.0, 24.0), egui::Align2::LEFT_TOP, format!("{n}"), ui::semi(34.0), t.ink);
        p.text(Pos2::new(big.right() + 8.0, big.bottom() - 8.0), egui::Align2::LEFT_BOTTOM, if n == 1.0 { "command" } else { "commands" }, ui::body(13.0), t.muted);
        let spent = ui::count(&ctx, kid("n-usd"), s.today.usd as f32, fresh);
        let big2 = p.text(c1.left_top() + Vec2::new(0.0, 72.0), egui::Align2::LEFT_TOP, usd(spent as f64), ui::semi(34.0), t.ink);
        p.text(Pos2::new(big2.right() + 8.0, big2.bottom() - 8.0), egui::Align2::LEFT_BOTTOM, "spent", ui::body(13.0), t.muted);
        let ai = s.today.calls;
        p.text(c1.left_top() + Vec2::new(0.0, 124.0), egui::Align2::LEFT_TOP, if ai == 0 { "No AI used yet today".to_string() } else { format!("{ai} needed the AI · {} tokens", tokens(s.today.tokens())) }, ui::body(12.5), t.muted);

        // A longer request's steps, ticking off as it goes (in place of the examples).
        let c2 = col(2);
        let planned = self.items.iter().find(|i| !i.plan.is_empty() && (i.state == ItemState::Working || i.finished.is_some_and(|f| f.elapsed() < Duration::from_secs(20))));
        if let Some(it) = planned {
            caps(c2, &format!("STEPS · {}", short(&it.intent, 30).to_uppercase()));
            let time = ctx.input(|i| i.time);
            for (k, stage) in it.plan.iter().enumerate() {
                let y = c2.top() + 26.0 + k as f32 * 30.0;
                if y + 26.0 > c2.bottom() {
                    break;
                }
                let n = k + 1;
                let done = it.state == ItemState::Done || n < it.at;
                let current = it.state == ItemState::Working && n == it.at;
                let failed = it.state == ItemState::Failed && n == it.at.max(1);
                let slot = kid(("stage", it.id % 32, k));
                let a = motion::animate(&ctx, slot.with("in"), 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
                let tick = motion::animate(&ctx, slot.with("tick"), if done { 1.0 } else { 0.0 }, Feel::BOUNCY);
                let c = Pos2::new(c2.left() + 9.0, y + 11.0);
                if current {
                    let pulse = 1.0 + 0.18 * ((time * 5.0).sin() as f32);
                    p.circle_filled(c, 8.0 * pulse, ui::alpha(t.amber, 0.22 * a));
                    p.circle_filled(c, 4.5, ui::alpha(t.amber, a));
                } else if failed {
                    p.circle_filled(c, 8.0, ui::alpha(t.red_ink, a));
                    ui::glyph(&p, c, icon::CLOSE, 8.0, ui::alpha(Color32::WHITE, a));
                } else {
                    p.circle_stroke(c, 7.5, Stroke::new(1.3, ui::alpha(ui::mix(t.line2, t.teal_ink, tick), a)));
                    if tick > 0.01 {
                        p.circle_filled(c, 8.0 * tick.min(1.15), ui::alpha(t.teal_ink, a));
                        ui::glyph(&p, c, icon::CHECK, 9.0 * tick.min(1.0), ui::alpha(Color32::WHITE, a));
                    }
                }
                let col = if current { t.ink } else if done { t.muted } else if failed { t.red_ink } else { t.faint };
                let font = if current { ui::semi(14.0) } else { ui::body(14.0) };
                let clip = p.with_clip_rect(c2);
                clip.text(Pos2::new(c2.left() + 26.0, c.y), egui::Align2::LEFT_CENTER, short(stage, 38), font, ui::alpha(col, a));
            }
            ctx.request_repaint();
        } else {
        caps(c2, "TRY SAYING");
        let examples = ["Open Gmail in Chrome", "Set the volume to 30", "Draft an email to Ravi", "Open Paint and draw a circle"];
        for (i, ex) in examples.iter().enumerate() {
            let r = Rect::from_min_size(c2.left_top() + Vec2::new(0.0, 24.0 + i as f32 * 30.0), Vec2::new(c2.width(), 26.0));
            if r.bottom() > c2.bottom() {
                break;
            }
            let resp = ui.interact(r, kid(("try", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = motion::animate(&ctx, kid(("try-h", i)), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
            let g = p.layout_no_wrap(format!("“{ex}”"), ui::body(14.0), t.ink);
            let gw = g.size().x;
            p.galley_with_override_text_color(Pos2::new(r.left() + 4.0 * h, r.center().y - g.size().y / 2.0), g, ui::mix(t.muted, t.ink, 0.55 + 0.45 * h));
            if h > 0.01 {
                ui::glyph(&p, Pos2::new(r.left() + gw + 14.0 + 4.0 * h, r.center().y + 1.0), icon::FORWARD, 11.0, ui::alpha(t.teal_ink, h));
            }
            if resp.clicked() {
                self.input = ex.to_string();
                ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cmd-edit")));
            }
        }
        }

        // Command box.
        let busy = self.shared.busy.load(Ordering::SeqCst);
        let mut submit = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(cmd), |ui| {
            submit = ui::command_box(ui, &mut self.input, busy, &t);
        });
        if submit {
            self.submit_typed();
        }
    }

    /// History: every request this session, newest first.
    fn history_page(&mut self, ui: &mut egui::Ui) {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let mut clear = false;
        let mut flag: Option<(u64, String)> = None;
        ui.horizontal(|ui| {
            let n = self.items.len();
            ui::label_caps(ui, &format!("this session · {n} {}", if n == 1 { "request" } else { "requests" }), &t);
            if n > 0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::link(ui, "Clear", &t).clicked() {
                        clear = true;
                    }
                });
            }
        });
        if clear {
            self.items.clear();
            self.toast("History cleared");
        }
        ui.add_space(10.0);
        if self.items.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(90.0, 62.0), Sense::hover());
                self.mascot.paint(ui.painter(), r, t.line2, 1.2);
                ui.add_space(12.0);
                ui.label(egui::RichText::new("Nothing yet").font(ui::semi(16.0)).color(t.ink));
                ui.label(egui::RichText::new("Say something like “open Gmail in Chrome”.").size(13.5).color(t.muted));
            });
            return;
        }
        let row_h = 60.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width();
            let (area, _) = ui.allocate_exact_size(Vec2::new(w, row_h * self.items.len() as f32 + 2.0), Sense::hover());
            let p = ui.painter().clone();
            p.rect(area, CornerRadius::same(14), t.sheet, Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
            let now = ctx.input(|i| i.time);
            let clip = ui.clip_rect();
            for (i, it) in self.items.iter().enumerate() {
                let slot = kid(("hist", it.id % 256));
                let target = area.top() + 1.0 + i as f32 * row_h;
                if target > clip.bottom() + 200.0 {
                    break;
                }
                if ui::slot_changed(&ctx, slot.with("id"), it.id) {
                    motion::set(&ctx, slot.with("y"), target - if i == 0 { 20.0 } else { 0.0 });
                    motion::set(&ctx, slot.with("in"), if i == 0 { 0.0 } else { 1.0 });
                }
                let y = motion::animate(&ctx, slot.with("y"), target, Feel::BOUNCY);
                let a = motion::animate(&ctx, slot.with("in"), 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
                let r = Rect::from_min_size(Pos2::new(area.left() + 1.0, y), Vec2::new(area.width() - 2.0, row_h));
                let resp = ui.interact(r, slot.with("r"), Sense::hover());
                let h = motion::animate(&ctx, slot.with("h"), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
                if h > 0.01 {
                    p.rect_filled(r.shrink2(Vec2::new(6.0, 4.0)), CornerRadius::same(10), ui::alpha(t.ground, h));
                }
                if i > 0 {
                    p.hline((r.left() + 20.0)..=(r.right() - 20.0), r.top(), Stroke::new(1.0, ui::alpha(t.line, a)));
                }
                let (dot, word) = match it.state {
                    ItemState::Done => (t.teal_ink, "done"),
                    ItemState::Failed => (t.red_ink, "not done"),
                    ItemState::Working => (t.amber_ink, "working"),
                    ItemState::Queued => (t.faint, "queued"),
                };
                let pulse = if it.state == ItemState::Working { 1.0 + 0.35 * (now * 6.0).sin() as f32 } else { 1.0 };
                p.circle_filled(Pos2::new(r.left() + 24.0, r.top() + 22.0), 4.0 * pulse, ui::alpha(dot, a));
                let tx = r.left() + 42.0 + 3.0 * h;
                let mut right = p.text(Pos2::new(r.right() - 20.0, r.top() + 22.0), egui::Align2::RIGHT_CENTER, ago(it.created), ui::mono_font(11.5), ui::alpha(t.faint, a));
                // "Didn't work?": mark a finished request as failed (written to the diary).
                if it.finished.is_some() && !it.flagged && h > 0.05 {
                    let g = p.layout_no_wrap("Didn't work?".into(), ui::body(12.0), t.red_ink);
                    let fr = Rect::from_min_size(Pos2::new(right.left() - 14.0 - g.size().x, r.top() + 22.0 - g.size().y / 2.0), g.size()).expand(4.0);
                    let fresp = ui.interact(fr, slot.with("flag"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let fh = motion::animate(&ctx, slot.with("fh"), if fresp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
                    if fh > 0.01 {
                        p.rect_filled(fr, CornerRadius::same(8), ui::alpha(t.red_ink, 0.08 * fh));
                    }
                    p.galley(fr.min + Vec2::splat(4.0), g, ui::alpha(ui::mix(t.muted, t.red_ink, fh), a * h));
                    if fresp.clicked() {
                        flag = Some((it.id, it.intent.clone()));
                    }
                    right = fr;
                }
                let tc = p.with_clip_rect(Rect::from_min_max(Pos2::new(tx, r.top()), Pos2::new(right.left() - 16.0, r.bottom())));
                tc.text(Pos2::new(tx, r.top() + 22.0), egui::Align2::LEFT_CENTER, &it.intent, ui::semi(14.5), ui::alpha(t.ink, a));
                let mut sub = vec![if it.flagged { "marked as not working".to_string() } else { word.to_string() }];
                if it.source == Source::Voice {
                    sub.push("spoken".into());
                }
                if it.state == ItemState::Working && !it.step.is_empty() {
                    sub.push(it.step.clone());
                }
                if !it.detail.is_empty() {
                    sub.push(it.detail.trim_start_matches("Not done: ").to_string());
                }
                let m = meta(it);
                if !m.is_empty() {
                    sub.push(m);
                }
                tc.text(Pos2::new(tx, r.top() + 41.0), egui::Align2::LEFT_CENTER, sub.join(" · "), ui::body(12.5), ui::alpha(if it.state == ItemState::Failed { t.red_ink } else { t.muted }, a));
            }
            if self.items.iter().any(|i| i.state == ItemState::Working) {
                ctx.request_repaint();
            }
        });
        if let Some((id, intent)) = flag {
            diary::write("flag", serde_json::json!({ "id": id, "intent": intent, "how": "history" }));
            if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                it.flagged = true;
            }
            self.toast("Marked as not working (in the diary)");
        }
    }

    fn usage_page(&mut self, ui: &mut egui::Ui, fresh: bool) {
        let t = self.theme.clone();
        let ctx = ui.ctx().clone();
        let s = self.today_usage();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui::sheet(ui, &t, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 34.0;
                    let money = ui::count(&ctx, kid("u-usd"), s.month.usd as f32, fresh);
                    let reqs = ui::count(&ctx, kid("u-req"), s.month.calls as f32, fresh).round() as u64;
                    let toks = ui::count(&ctx, kid("u-tok"), s.month.tokens() as f32, fresh).round() as u64;
                    for (v, l, size) in [(usd(money as f64), "last 30 days", 40.0), (reqs.to_string(), "AI requests", 28.0), (tokens(toks), "tokens", 28.0)] {
                        ui.vertical(|ui| {
                            ui.add_space(40.0 - size);
                            ui.label(egui::RichText::new(v).font(ui::semi(size)).color(t.ink));
                            ui.label(egui::RichText::new(l).size(12.5).color(t.muted));
                        });
                    }
                });
                ui.add_space(18.0);
                ui::bar_chart(ui, &s.daily, &t, fresh, |i, (tok, c)| {
                    let day = match s.daily.len() - 1 - i {
                        0 => "Today".to_string(),
                        1 => "Yesterday".to_string(),
                        n => format!("{n} days ago"),
                    };
                    format!("{day}\n{} tokens · {}", tokens(*tok), usd(*c))
                });
            });
            ui.add_space(14.0);
            ui::sheet(ui, &t, |ui| {
                let cols = 4.0;
                let w = (ui.available_width() / cols).floor();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (label, tot) in [("today", &s.today), ("7 days", &s.week), ("30 days", &s.month), ("all time", &s.all)] {
                        ui.allocate_ui(Vec2::new(w, 84.0), |ui| {
                            ui.set_width(w - 12.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui::label_caps(ui, label, &t);
                                ui.label(egui::RichText::new(usd(tot.usd)).font(ui::semi(20.0)).color(t.ink));
                                let n = tot.calls;
                                ui.label(egui::RichText::new(format!("{n} {}", if n == 1 { "request" } else { "requests" })).size(12.0).color(t.muted));
                                ui.label(egui::RichText::new(format!("{} tokens", tokens(tot.tokens()))).size(12.0).color(t.muted));
                            });
                        });
                    }
                });
            });
            ui.add_space(14.0);
            ui::sheet(ui, &t, |ui| {
                ui::label_caps(ui, "by model", &t);
                ui.add_space(6.0);
                if s.models.is_empty() {
                    ui.label(egui::RichText::new("No AI requests yet. Simple commands (open, volume, media, websites) never use the AI.").color(t.muted));
                    return;
                }
                egui::Grid::new("models").num_columns(5).spacing([30.0, 10.0]).show(ui, |ui| {
                    for h in ["Model", "Requests", "Input", "Output", "Cost"] {
                        ui.label(egui::RichText::new(h).size(12.0).color(t.faint));
                    }
                    ui.end_row();
                    for (m, tot) in &s.models {
                        ui.label(egui::RichText::new(pretty_model(m)).font(ui::semi(13.5)).color(t.ink));
                        ui.label(egui::RichText::new(tot.calls.to_string()).font(ui::mono_font(12.5)).color(t.muted));
                        ui.label(egui::RichText::new(format!("{} (+{} cached)", tokens(tot.input), tokens(tot.cache_read))).font(ui::mono_font(12.5)).color(t.muted));
                        ui.label(egui::RichText::new(tokens(tot.output)).font(ui::mono_font(12.5)).color(t.muted));
                        ui.label(egui::RichText::new(if tot.unpriced == tot.calls { "free".into() } else { usd(tot.usd) }).font(ui::mono_font(12.5)).color(t.ink));
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                ui.label(egui::RichText::new(format!("Average AI reply {:.1} s. Costs are estimates from list prices; speech recognition runs on this PC and is free.", s.all.avg_ms / 1000.0)).size(12.0).color(t.faint));
            });
            ui.add_space(12.0);
            if ui::link(ui, "Reset usage history", &t).clicked() {
                let _ = bj_exec::usage::clear();
                self.usage = None;
                self.toast("Usage history cleared");
            }
            ui.add_space(20.0);
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, fresh: bool) {
        let t = self.theme.clone();
        let mut s = self.settings.clone();
        let mut toast = None;
        // Opens at the top (egui would otherwise keep a scroll target from the first layout pass).
        let mut area = egui::ScrollArea::vertical().id_salt("settings-scroll").auto_shrink([false, false]);
        if fresh {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| {
            self.provider_settings(ui);
            ui::label_caps(ui, "Listening", &t);
            ui.add_space(6.0);
            ui::sheet(ui, &t, |ui| {
                let mic_now = self.voice.as_ref().map(|v| short(&v.mic, 40)).unwrap_or_default();
                ui::row(ui, "Microphone", &mic_now, &t, |ui| {
                    let cur = s.mic.clone().unwrap_or_else(|| "System default".into());
                    egui::ComboBox::from_id_salt("mic").selected_text(short(&cur, 30)).width(240.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.mic, None, "System default");
                        for m in &self.mics {
                            ui.selectable_value(&mut s.mic, Some(m.clone()), m.as_str());
                        }
                    });
                });
                if bj_platform::talk::supported() {
                    ui::divider(ui, &t);
                    if talk_key_row(ui, &t, &self.shared, &mut self.capturing, &mut s) {
                        toast = Some("Talk key set");
                    }
                    if s.talk_key != 0 {
                        ui::divider(ui, &t);
                        ui::row(ui, "Only listen with the key", "Ignore speech unless the talk key is held or hands-free is on", &t, |ui| {
                            ui::toggle(ui, &mut s.key_only, &t);
                        });
                    }
                }
                ui::divider(ui, &t);
                ui::row(ui, "Wake word", "Only act on sentences that start with “Bungee”", &t, |ui| {
                    ui::toggle(ui, &mut s.wake, &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Check what it heard", "Ask “Did you say …?” before acting", &t, |ui| {
                    ui::segmented(ui, &mut s.verify, &["When unsure", "Always", "Never"], &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Live captions", "Show your words while you speak (GPU)", &t, |ui| {
                    ui::toggle(ui, &mut s.live_captions, &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Language", "What you speak in. “Any” takes commands in Hindi, Kannada, Tamil… (hold the talk key or say “Bungee”)", &t, |ui| {
                    let now = LANGS.iter().find(|(c, _)| *c == s.lang).map_or("English", |(_, n)| *n);
                    egui::ComboBox::from_id_salt("lang").selected_text(now).show_ui(ui, |ui| {
                        for (c, n) in LANGS {
                            ui.selectable_value(&mut s.lang, c.to_string(), *n);
                        }
                    });
                });
                ui::divider(ui, &t);
                ui::row(ui, "End of sentence", "The pause that ends a command; shorter is faster", &t, |ui| {
                    ui.add(egui::Slider::new(&mut s.silence_ms, 250..=900).suffix(" ms"));
                });
                ui::divider(ui, &t);
                ui::row(ui, "Small speech model", "For PCs without an NVIDIA GPU (less accurate)", &t, |ui| {
                    ui::toggle(ui, &mut s.fast_model, &t);
                });
            });
            ui.add_space(20.0);
            ui::label_caps(ui, "What I know about you", &t);
            ui.add_space(6.0);
            if fresh || self.know.is_none() {
                self.know = Some(bj_exec::knowledge::Knowledge::open());
            }
            ui::sheet(ui, &t, |ui| {
                let Some(k) = self.know.as_mut() else { return };
                let facts: Vec<String> = k.facts().map(|e| e.text.clone()).collect();
                if facts.is_empty() {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("Nothing yet. Say “remember my brand is …”, or add it below. I also learn from what you tell me while I work.").size(13.0).color(t.muted));
                    ui.add_space(6.0);
                }
                let mut gone = None;
                for (i, f) in facts.iter().enumerate() {
                    if i > 0 {
                        ui::divider(ui, &t);
                    }
                    ui.horizontal(|ui| {
                        ui.set_min_height(38.0);
                        ui.label(egui::RichText::new(f.trim_start_matches("The user's ").trim_start_matches("The user ")).font(ui::body(14.0)).color(t.ink));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui::link(ui, "Forget", &t).clicked() {
                                gone = Some(f.clone());
                            }
                        });
                    });
                }
                if let Some(f) = gone {
                    k.remove(&f);
                }
                ui::divider(ui, &t);
                ui.add_space(6.0);
                let resp = ui::text_field(ui, &mut self.know_input, "Add something, like “my brand is Acme”", false, "know-add", &t);
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.know_input.trim().is_empty() {
                    let fact = bj_exec::knowledge::as_fact(self.know_input.trim());
                    toast = Some(if k.add_fact(&fact) { "Got it" } else { "I won't keep that (it looks like a password or code)" });
                    self.know_input.clear();
                }
                let lessons = k.entries.iter().filter(|e| e.kind == "lesson").count();
                ui.add_space(4.0);
                ui::row(ui, "Lessons from your corrections", &format!("{lessons} so far · say “that's wrong” when I make a mistake"), &t, |ui| {
                    if lessons > 0 && ui::link(ui, "Clear", &t).clicked() {
                        let texts: Vec<String> = k.entries.iter().filter(|e| e.kind == "lesson").map(|e| e.text.clone()).collect();
                        for x in texts {
                            k.remove(&x);
                        }
                    }
                });
            });
            ui.add_space(20.0);
            ui::label_caps(ui, "Doing", &t);
            ui.add_space(6.0);
            ui::sheet(ui, &t, |ui| {
                ui::row(ui, "Mode", "Guide points at what to click; Dry run only shows the plan", &t, |ui| {
                    ui::segmented(ui, &mut s.mode, &["Do it", "Guide me", "Dry run"], &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Outline targets", "A glowing ring shows what it is about to click", &t, |ui| {
                    ui::toggle(ui, &mut s.show_targets, &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Keep a diary", "What it heard and did, on this PC only, so failures can be looked into", &t, |ui| {
                    ui::toggle(ui, &mut s.diary, &t);
                });
                #[cfg(windows)]
                {
                    ui::divider(ui, &t);
                    ui::row(ui, "Glow while working", "A soft light along the screen's edges while a task runs", &t, |ui| {
                        ui::toggle(ui, &mut s.aura, &t);
                    });
                }
                ui::divider(ui, &t);
                ui::row(ui, "Stop when I take over", "Using the mouse or keyboard stops the task", &t, |ui| {
                    ui::toggle(ui, &mut s.takeover, &t);
                });
                ui::divider(ui, &t);
                ui::row(ui, "Background mode", "Never move my mouse or keyboard (some steps can't run)", &t, |ui| {
                    ui::toggle(ui, &mut s.background, &t);
                });
            });
            #[cfg(target_os = "macos")]
            {
                ui.add_space(20.0);
                ui::label_caps(ui, "Permissions", &t);
                ui.add_space(6.0);
                onboard::mac_permissions(ui, &t);
            }
            ui.add_space(20.0);
            ui::label_caps(ui, "About", &t);
            ui.add_space(6.0);
            ui::sheet(ui, &t, |ui| {
                let planner = match &self.planner {
                    None => "connecting…".to_string(),
                    Some(Ok(m)) => pretty_model(m),
                    Some(Err(e)) => format!("off ({})", short(e, 60)),
                };
                ui.add_space(4.0);
                ui::kv(ui, "AI planner", &planner, &t);
                if let Some(v) = &self.voice {
                    let model = v.model.trim_start_matches("ggml-").trim_end_matches(".bin").to_string();
                    ui::kv(ui, "Speech model", &format!("{model} on the {}", if v.gpu { "GPU" } else { "CPU" }), &t);
                    ui::kv(ui, "Speech detector", if v.neural { "Silero (ignores noise and music)" } else { "loudness" }, &t);
                }
                ui::kv(ui, "Hotkey", &format!("{}: listen now", onboard::hotkey_label()), &t);
                if self.settings.talk_key != 0 {
                    let k = bj_platform::talk::key_name(self.settings.talk_key);
                    ui::kv(ui, "Talk key", &format!("hold {k} to talk, double-press for hands-free"), &t);
                }
                ui::kv(ui, "Animations", if motion::reduced(ui.ctx()) { "reduced (system setting)" } else { "on" }, &t);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui::button(ui, "Forget what it learned", ui::Btn::Ghost, &t).clicked() {
                        let mut m = bj_exec::memory::Memory::open();
                        toast = Some(if m.clear().is_ok() { "Memory cleared" } else { "Could not clear memory" });
                    }
                    if ui::button(ui, "Open diary", ui::Btn::Ghost, &t).clicked() {
                        let p = diary::path();
                        let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "notepad.exe" }).arg(p).spawn();
                    }
                    if ui::button(ui, "Open logs folder", ui::Btn::Ghost, &t).clicked() {
                        let dir = bj_platform::data_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "explorer.exe" }).arg(dir).spawn();
                    }
                    if ui::button(ui, "Refresh microphones", ui::Btn::Ghost, &t).clicked() {
                        toast = Some("Microphones refreshed");
                    }
                });
                ui.add_space(4.0);
            });
            ui.add_space(16.0);
            if ui::link(ui, "Back to the bar", &t).clicked() {
                toast = Some("bar");
            }
            ui.add_space(24.0);
        });
        if let Some(m) = toast {
            if m == "bar" {
                let ctx = ui.ctx().clone();
                self.set_compact(&ctx, true);
            } else {
                if m == "Microphones refreshed" {
                    self.mics = bj_voice::input_devices();
                }
                self.toast(m);
            }
        }
        // The provider section applies its own changes; keep them.
        s.provider = self.settings.provider.clone();
        s.model = self.settings.model.clone();
        s.base_url = self.settings.base_url.clone();
        self.apply(s);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Yes,
    No,
    Stop,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::Yes => "Yes",
            Act::No => "No",
            Act::Stop => "Stop",
        }
    }
}

/// The talk key row (Settings and onboarding): a keycap to click and then press a key. Returns
/// true when a new key was just set.
fn talk_key_row(ui: &mut egui::Ui, t: &Theme, shared: &agent::Shared, capturing: &mut bool, s: &mut Settings) -> bool {
    let mut set = false;
    if let Some(vk) = shared.captured.lock().unwrap().take() {
        *capturing = false;
        if vk != 0 {
            s.talk_key = vk;
            set = true;
        }
    }
    if *capturing {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    ui::row(ui, "Talk key", "Hold it and talk, let go to send · double-press for hands-free", t, |ui| {
        let name = if *capturing { "Press a key…".to_string() } else if s.talk_key == 0 { "Off".to_string() } else { bj_platform::talk::key_name(s.talk_key) };
        if ui::keycap(ui, &name, *capturing, t).on_hover_text("Click, then press the key you want (Esc cancels)").clicked() {
            *capturing = !*capturing;
            if *capturing {
                bj_platform::talk::capture();
            } else {
                bj_platform::talk::cancel_capture();
            }
        }
        ui.add_space(6.0);
        if s.talk_key != 0 && !*capturing && ui::link(ui, "Turn off", t).clicked() {
            s.talk_key = 0;
        }
    });
    set
}

/// `--page history|usage|settings`: open the window on that page (for screenshots and links).
fn start_page() -> Page {
    let args: Vec<String> = std::env::args().collect();
    let name = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).map(|s| s.to_lowercase());
    match name.as_deref() {
        Some("history") => Page::History,
        Some("usage") => Page::Usage,
        Some("settings") => Page::Settings,
        _ => Page::Now,
    }
}

fn kid(k: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
    egui::Id::unique(k)
}

fn lerp_rect(a: Rect, b: Rect, k: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * k, a.max + (b.max - a.max) * k)
}

/// "just now", "3 min ago", "2 h ago".
fn ago(t: Instant) -> String {
    match t.elapsed().as_secs() {
        0..=44 => "just now".into(),
        45..=3599 => format!("{} min ago", (t.elapsed().as_secs() + 30) / 60),
        s => format!("{} h ago", s / 3600),
    }
}

/// Wrapped text with tracking, keeping only the last `max_rows` rows.
fn layout_wrapped(p: &egui::Painter, text: &str, font: &egui::FontId, tracking: f32, width: f32, max_rows: usize) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.append(text, 0.0, egui::TextFormat { font_id: font.clone(), color: Color32::WHITE, extra_letter_spacing: tracking, ..Default::default() });
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows, break_anywhere: false, overflow_character: Some('…') };
    p.layout_job(job)
}

#[allow(clippy::too_many_arguments)]
fn draw_line(p: &egui::Painter, l: &Line, left_mid: Pos2, alpha: f32, main: &egui::FontId, sub: &egui::FontId, max_w: f32, ink: Color32, sub_col: Color32) {
    let a = alpha.clamp(0.0, 1.0);
    let mut job = egui::text::LayoutJob::default();
    job.append(&l.text, 0.0, egui::TextFormat { font_id: main.clone(), color: ui::alpha(ink, a), ..Default::default() });
    if !l.sub.is_empty() {
        job.append(&l.sub, 10.0, egui::TextFormat { font_id: sub.clone(), color: ui::alpha(sub_col, a), ..Default::default() });
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
    let g = p.layout_job(job);
    p.galley(Pos2::new(left_mid.x, left_mid.y - g.size().y / 2.0), g, ink);
}

fn make_tray(tx: Sender<TrayCmd>, ctx: egui::Context) -> Option<tray_icon::TrayIcon> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    let menu = Menu::new();
    let bar = MenuItem::new("Show the bar", true, None);
    let window = MenuItem::new("Open the window", true, None);
    let hide = MenuItem::new("Hide", true, None);
    let pause = MenuItem::new("Pause / resume listening", true, None);
    let quit = MenuItem::new("Quit bungeejump", true, None);
    for it in [&bar, &window, &hide, &pause] {
        menu.append(it).ok()?;
    }
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&quit).ok()?;
    let ids = [bar.id().clone(), window.id().clone(), hide.id().clone(), pause.id().clone(), quit.id().clone()];
    {
        let (tx, ctx) = (tx.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let cmd = match ids.iter().position(|i| *i == e.id) {
                Some(0) => TrayCmd::ShowBar,
                Some(1) => TrayCmd::OpenWindow,
                Some(2) => TrayCmd::HideBar,
                Some(3) => TrayCmd::TogglePause,
                Some(4) => TrayCmd::Quit,
                _ => return,
            };
            let _ = tx.send(cmd);
            ctx.request_repaint();
        })));
    }
    tray_icon::TrayIconEvent::set_event_handler(Some(move |e: tray_icon::TrayIconEvent| {
        let open = matches!(e, tray_icon::TrayIconEvent::DoubleClick { .. })
            || matches!(e, tray_icon::TrayIconEvent::Click { button: tray_icon::MouseButton::Left, button_state: tray_icon::MouseButtonState::Up, .. });
        if open {
            let _ = tx.send(TrayCmd::ShowBar);
            ctx.request_repaint();
        }
    }));
    let n = small_icon_px();
    let icon = tray_icon::Icon::from_rgba(icon_rgba(n), n, n).ok()?;
    tray_icon::TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("bungeejump: just say a command").with_icon(icon).build().ok()
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
        // Keep the listening mode (changed by buttons, hotkey or talk key) for the next start.
        let lm = self.listen_mode();
        if self.settings.listen != lm {
            self.settings.listen = lm;
        }
        // `--run "command"`: do it once at start, as if typed.
        if let Some(cmd) = RUN_ARG.lock().unwrap().take() {
            self.input = cmd;
            self.submit_typed();
        }
        self.demo_tick();
        self.sample_level();
        // Closing the full window goes back to the bar; Quit (tray menu) really exits.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self._tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.settings.compact {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                self.set_compact(ctx, true);
            }
        }
        if self.quitting {
            self.voice_stop.store(true, Ordering::SeqCst);
        }
        // First frame: the pill goes to the top centre of the screen (or where it was left).
        if !self.placed {
            if let Some(mon) = ctx.input(|i| i.viewport().monitor_size) {
                self.placed = true;
                if self.settings.compact {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(self.win_w, PILL_H + 2.0 * MARGIN)));
                    let pos = self.settings.pos.unwrap_or(((mon.x - self.win_w) / 2.0, 4.0));
                    let pos = (pos.0.clamp(0.0, (mon.x - 80.0).max(0.0)), pos.1.clamp(0.0, (mon.y - 40.0).max(0.0)));
                    self.settings.pos = Some(pos);
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(pos.0, pos.1)));
                } else {
                    self.set_compact(ctx, false);
                }
            }
        }
        if self.settings.compact {
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                self.settings.pos = Some((r.min.x, r.min.y));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.hwnd.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = frame.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = Some(w.hwnd.get());
                    set_window_icons(w.hwnd.get());
                }
            }
        }
        self.apply_window_style();
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default_margins().frame(egui::Frame::NONE).show(ui, |ui| {
            if self.settings.compact {
                self.bar(ui);
            } else if !self.settings.onboarded && self.demo.is_none() {
                self.onboarding(ui);
            } else {
                self.full(ui);
            }
        });
        // Repaint only while something moves: springs and the character ask for frames
        // themselves (vsync while they move). Otherwise wake for the character's next idle
        // gesture and for timed text (done, toasts), at most twice a second.
        let now = ctx.input(|i| i.time);
        let wait = self.mascot_due.map(|d| (d - now).max(0.0)).unwrap_or(0.5).min(0.5);
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        {
            // Memory in the log every 10 minutes (every 10 s with BJ_TRACE_MEM=1, plus egui internals).
            static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sec = now as u64;
            let detail = std::env::var_os("BJ_TRACE_MEM").is_some();
            if !detail && sec >= LAST.load(Ordering::Relaxed) + 600 {
                LAST.store(sec, Ordering::Relaxed);
                eprintln!("[mem t={sec}s] {:.0} MB", private_mb());
            }
            if detail && sec >= LAST.load(Ordering::Relaxed) + 10 {
                LAST.store(sec, Ordering::Relaxed);
                let atlas = ctx.fonts(|f| (f.font_image_resolution(), f.font_atlas_fill_ratio(), f.num_galleys_in_cache()));
                let tex = ctx.tex_manager().read().num_allocated();
                let frames = ctx.cumulative_frame_nr();
                let mem = ctx.memory(|m| format!("{:?}", m.data.len()));
                eprintln!("[mem t={sec}] {:.0} MB atlas {atlas:?} textures {tex} frames {frames} data {mem} items {}", private_mb(), self.items.len());
            }
        }
        if std::env::var_os("BJ_TRACE_REPAINT").is_some() {
            // Diagnostics: frames per second and what asked for them.
            let n = ctx.cumulative_frame_nr();
            let causes: Vec<String> = ctx.repaint_causes().iter().map(|c| c.to_string()).collect();
            if !causes.is_empty() {
                eprintln!("[frame {n} t={now:.2}] {}", causes.join(" | "));
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("settings2", self.settings.to_json());
    }
}

/// How far (in pixels) a maximized window extends past its monitor's work area on each side.
#[cfg(windows)]
fn maximized_overhang(h: isize) -> [f32; 4] {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let hwnd = HWND(h as *mut _);
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return [0.0; 4];
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return [0.0; 4];
        }
        let w = mi.rcWork;
        [(w.left - r.left).max(0) as f32, (w.top - r.top).max(0) as f32, (r.right - w.right).max(0) as f32, (r.bottom - w.bottom).max(0) as f32]
    }
}
#[cfg(not(windows))]
fn maximized_overhang(_h: isize) -> [f32; 4] {
    [0.0; 4]
}

/// Taskbar and Alt+Tab icons from the exe's embedded .ico, each drawn for its exact size (a single
/// bitmap scaled down by Windows looks soft).
#[cfg(windows)]
fn set_window_icons(h: isize) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        for (which, cx) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let n = GetSystemMetrics(cx);
            if let Ok(icon) = LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, n, n, LR_DEFAULTCOLOR) {
                SendMessageW(HWND(h as *mut _), WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}
#[cfg(not(windows))]
fn set_window_icons(_h: isize) {}

/// Tray icon size for this display (16 px at 100 %, 24 at 150 %, 32 at 200 %).
fn small_icon_px() -> u32 {
    #[cfg(windows)]
    unsafe {
        let n = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON);
        if n >= 16 {
            return n as u32;
        }
    }
    32
}

/// `bungeejump --window` starts with the full window instead of the bar.
const LISTEN_MODES: [&str; 3] = ["Paused", "Listening", "Hands-free"];

/// `--run <command words…>`: a command to carry out once the app starts.
static RUN_ARG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn run_arg() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let i = args.iter().position(|a| a == "--run")?;
    let cmd = args[i + 1..].iter().take_while(|a| !a.starts_with("--")).cloned().collect::<Vec<_>>().join(" ");
    (!cmd.trim().is_empty()).then_some(cmd)
}

fn open_window_flag() -> bool {
    std::env::args().skip(1).any(|a| a == "--window" || a == "-w")
}

/// No saved "onboarded" (a new install), or `--onboarding`.
fn first_run(saved_app_ron: &str) -> bool {
    std::env::args().any(|a| a == "--onboarding") || !saved_app_ron.contains("\\\"onboarded\\\":true")
}

/// This process's private (committed) memory in MB, for the log.
fn private_mb() -> f64 {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32).is_ok() {
            return c.PrivateUsage as f64 / 1048576.0;
        }
    }
    0.0
}

/// Release builds have no console, so `eprintln!` output and panics would vanish: send them to
/// `%LOCALAPPDATA%\bungeejump\logs\bungeejump.log` (kept under 5 MB, one older file kept), so a
/// problem can be traced after the fact. Left alone when stderr already goes somewhere.
fn start_log() {
    let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME")).map(std::path::PathBuf::from);
    let Some(dir) = base.map(|b| b.join("bungeejump").join("logs")) else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("bungeejump.log");
    if std::fs::metadata(&path).map(|m| m.len() > 5 << 20).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("bungeejump.old.log"));
    }
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    use std::io::Write;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = writeln!(f, "\n=== bungeejump {} started (unix {secs}), args {:?}", env!("CARGO_PKG_VERSION"), std::env::args().skip(1).collect::<Vec<_>>());
    let log_path = path.clone();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&log_path) {
            let thread = std::thread::current().name().unwrap_or("?").to_string();
            let _ = writeln!(f, "PANIC in thread {thread}: {info}");
        }
        prev(info);
    }));
    #[cfg(windows)]
    unsafe {
        use std::os::windows::io::IntoRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE};
        let missing = GetStdHandle(STD_ERROR_HANDLE).map(|h| h.is_invalid() || h.0.is_null()).unwrap_or(true);
        if missing {
            let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE(f.into_raw_handle()));
        }
    }
}

/// One app per data folder: a second launch brings the running one forward and exits (two would
/// both listen to the microphone and both act on every command). `BJ_MULTI=1` allows more.
#[cfg(windows)]
fn already_running() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    if std::env::var_os("BJ_MULTI").is_some() {
        return false;
    }
    let root = repo_root().to_string_lossy().to_lowercase();
    let mut h: u32 = 2166136261;
    for b in root.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    unsafe {
        // Held (leaked) for the life of the process.
        let Ok(_m) = CreateMutexW(None, false, &HSTRING::from(format!("Local\\bungeejump-gui-{h:08x}"))) else { return false };
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        // Bring the running copy forward: the "bungeejump" window whose process is this same
        // program (another install may be running too).
        use windows::Win32::Foundation::{CloseHandle, HWND};
        use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
        let me = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_lowercase());
        let mut after: Option<HWND> = None;
        while let Ok(w) = FindWindowExW(None, after, None, &HSTRING::from("bungeejump")) {
            after = Some(w);
            let mut pid = 0u32;
            GetWindowThreadProcessId(w, Some(&mut pid));
            let Ok(ph) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let path = QueryFullProcessImageNameW(ph, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).ok().map(|_| String::from_utf16_lossy(&buf[..len as usize]).to_lowercase());
            let _ = CloseHandle(ph);
            if path.is_some() && path == me {
                let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
                let _ = SetForegroundWindow(w);
                break;
            }
        }
    }
    eprintln!("bungeejump is already running (for this folder); showing it instead.");
    true
}
#[cfg(not(windows))]
fn already_running() -> bool {
    false
}

fn main() -> eframe::Result {
    *RUN_ARG.lock().unwrap() = run_arg();
    // The speech recognizer runs in a child copy of this program (see bj_voice::worker); its
    // messages go to the parent's log through the inherited stderr.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(bj_voice::worker::FLAG) {
        bj_voice::worker::serve(&args[2..]);
    }
    start_log();
    if already_running() {
        return Ok(());
    }
    let icon = egui::IconData { rgba: icon_rgba(64), width: 64, height: 64 };
    // Read the saved layout early so the first frame already has the right shape.
    let saved = eframe::storage_dir("bungeejump").and_then(|d| std::fs::read_to_string(d.join("app.ron")).ok()).unwrap_or_default();
    let compact = std::env::args().any(|a| a == "--bar")
        || (!open_window_flag() && !first_run(&saved) && !saved.contains("\\\"compact\\\":false"));
    let vb = egui::ViewportBuilder::default().with_title("bungeejump").with_icon(Arc::new(icon)).with_transparent(true);
    // macOS: no system shadow. The bar is a transparent window around a drawn capsule, and a
    // window shadow would outline (and ghost) the invisible rectangle; Windows clips it instead.
    #[cfg(target_os = "macos")]
    let vb = vb.with_has_shadow(false);
    let vb = if compact {
        vb.with_inner_size(Vec2::new(PILL_MIN + 2.0 * MARGIN, PILL_H + 2.0 * MARGIN)).with_decorations(false).with_resizable(false).with_always_on_top().with_taskbar(false)
    } else {
        vb.with_inner_size(FULL).with_min_inner_size([720.0, 500.0]).with_decorations(false).with_resizable(true)
    };
    // The app places and sizes its own window (pill or full); eframe must not restore an old size.
    // Settings live in %APPDATA%\bungeejump\data\app.ron. eframe asks Windows for the folder itself;
    // going by the APPDATA variable instead lets a test copy keep its own settings.
    let persistence_path = std::env::var_os("APPDATA").filter(|_| cfg!(windows)).map(|d| std::path::PathBuf::from(d).join("bungeejump").join("data").join("app.ron"));
    let options = eframe::NativeOptions { viewport: vb, persist_window: false, persistence_path, ..Default::default() };
    eframe::run_native("bungeejump", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
