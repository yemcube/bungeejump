//! Executor: runs JSONL action programs against a [`Platform`], waits on expectations, gates risky
//! steps, writes a per-run trace and drives the plan -> act -> replan loop.
//!
//! M2 scope notes (hardening comes in M3/M4):
//! - settle is expectation-driven plus a fixed 50 ms after steps that have no `then`;
//! - all steps stream as they arrive (M3 holds write steps until the program is complete);
//! - risk is a runtime keyword/context heuristic; the model can only raise it (review C3).

pub mod knowledge;
pub mod memory;
pub mod draw;
pub mod howto;
pub mod recent;
pub mod reflex;
pub mod undo;
pub mod usage;

use anyhow::{anyhow, bail, Result};
use bj_brain::program::{parse_line, Expect, Final, Line, Op, Step, Target};
use bj_brain::{PlanEvent, PlanRequest, PlanStats, Planner};
use bj_platform::{Action, Platform, Pointer, Selector, WindowInfo};
use bj_world::Digest;
use regex::Regex;
use serde_json::{json, Value};
use std::fs::File;
use std::io::Write;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// How steps are carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Do it.
    #[default]
    Act,
    /// Point at each target on screen (outline + label) instead of clicking: the user does it.
    Guide,
    /// Plan only: report the steps, touch nothing.
    DryRun,
}

/// Called with a short description of each step as it starts ("click “Send”").
pub type StepFn = Arc<dyn Fn(String) + Send + Sync>;
/// Takes what the user said while the task runs ("no, the other one", "up up"), oldest first.
pub type SteerFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// What a run is doing, for the window: phases, the planner's stage plan, what it learned.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// "Thinking…", "Looking at the screen…", "Checking it worked…", "Using what I know: …".
    Status(String),
    /// The stages of a longer task ("Open YouTube", "Find the channel", "Subscribe").
    Plan(Vec<String>),
    /// Now working on this stage (1-based).
    At(usize),
    /// A fact about the user was kept.
    Learned(String),
    /// Something to tell the user ("I know 3 things about you: …").
    Say(String),
}

pub type EventFn = Arc<dyn Fn(RunEvent) + Send + Sync>;

#[derive(Clone)]
pub struct Options {
    /// Auto-approve risky steps. Test harnesses only.
    pub yes: bool,
    pub max_calls: u32,
    pub max_time: Duration,
    pub verbose: bool,
    pub mode: Mode,
    /// Never take the mouse, keyboard or foreground: accessibility actions only.
    pub background: bool,
    /// Outline each target briefly on screen before acting on it.
    pub show_targets: bool,
    pub on_step: Option<StepFn>,
    pub on_event: Option<EventFn>,
    pub steer: Option<SteerFn>,
}

impl Default for Options {
    fn default() -> Self {
        let max_calls = std::env::var("BJ_MAX_CALLS").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
        Self { yes: false, max_calls, max_time: Duration::from_secs(60), verbose: true, mode: Mode::Act, background: false, show_targets: false, on_step: None, on_event: None, steer: None }
    }
}

static LAST_TRACE: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// The detailed trace file of the most recent run (for the app's diary).
pub fn last_trace() -> Option<std::path::PathBuf> {
    LAST_TRACE.lock().unwrap().clone()
}

pub struct Trace {
    t0: Instant,
    file: Option<File>,
    pub path: Option<std::path::PathBuf>,
}

impl Trace {
    pub fn new() -> Self {
        let dir = std::env::var("BJ_TRACE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| {
            bj_platform::data_dir().join("traces")
        });
        let _ = std::fs::create_dir_all(&dir);
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = dir.join(format!("run_{ms}.jsonl"));
        let file = File::create(&path).ok();
        *LAST_TRACE.lock().unwrap() = Some(path.clone());
        Self { t0: Instant::now(), file, path: Some(path) }
    }
    pub fn ms(&self) -> f64 {
        self.t0.elapsed().as_secs_f64() * 1000.0
    }
    pub fn ev(&mut self, kind: &str, mut data: Value) {
        if !data.is_object() {
            data = json!({ "data": data });
        }
        data["t_ms"] = json!((self.ms() * 10.0).round() / 10.0);
        data["ev"] = json!(kind);
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{data}");
        }
    }
}

#[derive(Debug)]
pub enum Outcome {
    Done,
    Failed(String),
    Asked(String),
    Killed,
}

pub type ConfirmFn = Box<dyn FnMut(&str) -> bool>;

/// Run one spoken or typed request the way `bj "..."` does: a reflex when it is one, otherwise
/// memory or the planner. Returns the outcome and how it was handled (see `Executor::route`).
pub fn run_command(
    p: &mut dyn Platform,
    intent: &str,
    t_submit: Instant,
    planner: Option<Arc<dyn Planner>>,
    confirm: ConfirmFn,
    target: Option<WindowInfo>,
    opts: Options,
) -> Result<(Outcome, &'static str)> {
    let mut ex = Executor::new(p, Options { yes: false, verbose: false, ..opts }, confirm);
    ex.t_submit = t_submit;
    let res = run_command_in(&mut ex, intent, t_submit, planner, target.clone());
    // The session's running memory: what was asked, what was done where, how it ended.
    let outcome = match &res {
        Ok((Outcome::Done, _)) => "said done".to_string(),
        Ok((Outcome::Killed, _)) => "stopped by the user".to_string(),
        Ok((Outcome::Asked(q), _)) => format!("asked the user: {q}"),
        Ok((Outcome::Failed(w), _)) => format!("failed: {}", clean_need_ai_text(w)),
        Err(e) => format!("error: {e:#}"),
    };
    let window = ex.worked_in.clone().or_else(|| target.as_ref().map(|t| t.title.clone()));
    recent::record(intent, window.as_deref(), &ex.did, &outcome);
    // What it changed, for "undo" / "open it again". An undo or reopen is not itself undone.
    let is_history = matches!(reflex::parse(intent), Some(reflex::Reflex::History(reflex::Hist::Undo(_) | reflex::Hist::Reopen)));
    if !is_history && matches!(res, Ok((Outcome::Done, _))) {
        let replayed = ex.replayed.take();
        undo::record(replayed.as_deref().unwrap_or(intent), ex.route, &ex.did, std::mem::take(&mut ex.backs));
    }
    res
}

fn run_command_in(
    ex: &mut Executor,
    intent: &str,
    t_submit: Instant,
    planner: Option<Arc<dyn Planner>>,
    target: Option<WindowInfo>,
) -> Result<(Outcome, &'static str)> {
    // Rock, paper, scissors with the webcam.
    if let Some(pl) = &planner {
        if ex.opts.mode == Mode::Act && is_rock_paper_scissors(intent) {
            let out = ex.rock_paper_scissors(pl.clone(), target)?;
            return Ok((out, "ai"));
        }
    }
    let mut simple = reflex::parse(intent);
    // "close orbit player", "close Spotify and Teams": closing apps that are open, by name, needs
    // no model call.
    if simple.is_none() && ex.opts.mode == Mode::Act {
        if let Some((names, all)) = reflex::close_names(intent) {
            let wins = ex.p.windows().unwrap_or_default();
            if names.iter().all(|n| wins.iter().any(|w| reflex::names_open_app(n, &w.title, &w.process))) {
                ex.trace.ev("close_names", json!({ "names": names, "all": all }));
                if names.len() == 1 {
                    simple = Some(reflex::Reflex::Close { app: Some(names[0].clone()), all });
                } else {
                    for n in &names {
                        let r = reflex::Reflex::Close { app: Some(n.clone()), all };
                        let out = ex.run_reflex(&r, &format!("close {n}"), None, t_submit)?;
                        ex.did.push(format!("close {n} ({})", if matches!(out, Outcome::Done) { "done" } else { "not done" }));
                        if !matches!(out, Outcome::Done) {
                            return Ok((out, "simple"));
                        }
                    }
                    ex.route = "simple";
                    return Ok((Outcome::Done, "simple"));
                }
            }
        }
    }
    // A spoken series ("close it and open Paint", "open Notepad, then type hello"): the leading steps
    // that are simple commands run on their own, with no model call; whatever follows goes to the
    // planner as one request (it may point back: "...and align that to the top").
    if simple.is_none() {
        let parts = reflex::split_series(intent);
        let lead = parts.iter().take_while(|p| reflex::parse(p).is_some()).count();
        if parts.len() > 1 && lead > 0 {
            ex.trace.ev("series", json!({ "steps": parts, "simple": lead }));
            let mut route = "simple";
            for (k, part) in parts[..lead].iter().enumerate() {
                let (out, r) = run_command_in(ex, part, t_submit, planner.clone(), if k == 0 { target.clone() } else { None })?;
                ex.did.push(format!("{part} ({})", if matches!(out, Outcome::Done) { "done" } else { "not done" }));
                if !matches!(out, Outcome::Done) {
                    return Ok((out, r));
                }
                route = r;
                // Let a window that just opened take the front before the next step looks.
                std::thread::sleep(Duration::from_millis(250));
            }
            if lead == parts.len() {
                ex.route = route;
                return Ok((Outcome::Done, route));
            }
            let rest = parts[lead..].join(", then ");
            return run_command_in(ex, &rest, Instant::now(), planner, None);
        }
    }
    // "undo", "open it again", "redo", "do it again": from what the last requests did.
    if let Some(reflex::Reflex::History(h)) = &simple {
        return ex.history(h.clone(), intent, t_submit, planner, target);
    }
    // "open X": an installed app, else a website, else a near name to offer, else the planner.
    if let Some(reflex::Reflex::Open(name)) = &simple {
        match route_open(ex.p, name) {
            OpenRoute::App => {}
            OpenRoute::Url(url) => simple = Some(reflex::Reflex::OpenUrl { url, browser: None }),
            OpenRoute::Suggest(s) => {
                ex.route = "simple";
                return Ok((Outcome::Asked(format!("Did you mean “{s}”?")), ex.route));
            }
            OpenRoute::Unknown => {
                if planner.is_none() {
                    return Ok((Outcome::Failed(format!("I don't know an app or website called “{name}”")), "simple"));
                }
                simple = None;
            }
        }
    }
    if let Some(r) = simple {
        if ex.opts.mode != Mode::Act {
            ex.route = "simple";
            ex.progress(&format!("{intent} (a simple command; nothing was done in {} mode)", if ex.opts.mode == Mode::Guide { "guide" } else { "dry-run" }));
            return Ok((Outcome::Done, ex.route));
        }
        let out = ex.run_reflex(&r, intent, target.clone(), t_submit)?;
        match (&out, &planner) {
            // The rules could not place the name: let the planner look at the screen.
            (o, Some(pl)) if needs_ai(o) => {
                ex.trace.ev("reflex_to_ai", json!({ "why": format!("{o:?}") }));
                let out = ex.run_intent(pl.clone(), intent, target)?;
                return Ok((out, ex.route));
            }
            _ => return Ok((clean_need_ai(out), ex.route)),
        }
    }
    let Some(pl) = planner else {
        return Ok((Outcome::Failed("this needs the AI planner, but no API key is set (ANTHROPIC_API_KEY in .env)".into()), "ai"));
    };
    let out = ex.run_intent(pl, intent, target)?;
    Ok((out, ex.route))
}

/// The most planner rounds a task in stages may use (see `PLAN` in the planner prompt).
const PLAN_MAX_CALLS: u32 = 16;

/// Requests that came from the microphone, with the words speech-to-text was unsure of: the
/// planner reads such a request as possibly misheard ("fast profile" -> "first profile").
static SPOKEN: std::sync::Mutex<Vec<(String, Vec<String>, Instant)>> = std::sync::Mutex::new(Vec::new());

/// `intent` was spoken; `unsure` are the words the recognizer was least sure of.
pub fn mark_spoken(intent: &str, unsure: &[String]) {
    let k = intent.trim().to_lowercase();
    if k.is_empty() {
        return;
    }
    let mut v = SPOKEN.lock().unwrap();
    v.retain(|(i, _, at)| *i != k && at.elapsed() < Duration::from_secs(600));
    v.push((k, unsure.to_vec(), Instant::now()));
    if v.len() > 32 {
        v.remove(0);
    }
}

/// Some(unsure words) when `intent` (or the request it was made from) was spoken.
pub fn spoken_words(intent: &str) -> Option<Vec<String>> {
    let k = intent.trim().to_lowercase();
    let v = SPOKEN.lock().unwrap();
    v.iter().rev().find(|(i, _, _)| k == *i || k.contains(i.as_str()) || (i.len() > 8 && i.contains(k.as_str()))).map(|(_, u, _)| u.clone())
}

/// Names the user said "no" to this session ("open cloud" -> "Did you mean Cloudflare?" -> no):
/// not offered again for that word.
static REJECTED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The user said no to `suggestion` for `heard`.
pub fn reject_suggestion(heard: &str, suggestion: &str) {
    let k = (bj_platform::names::normalize(heard), suggestion.to_lowercase());
    let mut r = REJECTED.lock().unwrap();
    if !r.contains(&k) {
        r.push(k);
    }
}

fn rejected(heard: &str, suggestion: &str) -> bool {
    let k = (bj_platform::names::normalize(heard), suggestion.to_lowercase());
    REJECTED.lock().unwrap().contains(&k)
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpenRoute {
    App,
    Url(String),
    Suggest(String),
    Unknown,
}

/// Names the platform launches without the app index (system apps and aliases).
const BUILTIN_APPS: &[&str] = &["notepad", "calculator", "calc", "paint", "mspaint", "file explorer", "explorer", "files", "settings",
    "edge", "microsoft edge", "browser", "character map", "charmap", "vs code", "vscode", "visual studio code", "code", "terminal",
    "windows terminal", "word", "excel", "outlook", "teams", "task manager", "control panel", "command prompt", "powershell",
    // macOS names the backend maps itself
    "textedit", "finder", "safari", "system settings", "system preferences", "activity monitor", "preview", "notes", "mail", "messages"];

/// What "open `name`" should do.
pub fn route_open(p: &mut dyn Platform, name: &str) -> OpenRoute {
    use bj_platform::names::{best, normalize, MAYBE, SURE};
    let n = normalize(name);
    if BUILTIN_APPS.contains(&n.as_str()) || name.contains(':') || name.contains('\\') {
        return OpenRoute::App;
    }
    let apps = p.apps();
    if apps.is_empty() {
        // No index on this platform: keep the old behaviour, unless it is plainly a website.
        return reflex::site(name).map(|u| OpenRoute::Url(u.to_string())).unwrap_or(OpenRoute::App);
    }
    let app = best(name, apps.iter().map(|a| a.name.as_str()));
    if app.is_some_and(|(_, sc)| sc >= SURE) {
        return OpenRoute::App;
    }
    if let Some(u) = reflex::site(name) {
        return OpenRoute::Url(u.to_string());
    }
    let site = best(name, reflex::SITES.iter().map(|(k, _)| *k));
    let pick = [app, site].into_iter().flatten().fold(None, |acc: Option<(&str, f32)>, x| match acc {
        Some(a) if a.1 >= x.1 => Some(a),
        _ => Some(x),
    });
    match pick {
        // A near name is offered only for a short name that was probably misheard ("jim" ->
        // Gmail); a longer phrase is a task for the planner, not a misspelt app.
        // Nor is a thing inside an app ("open first profile", "open the drafts tab", misheard as
        // "fast profile"): the planner finds it on the screen.
        Some((s, sc)) if sc >= MAYBE && name.split_whitespace().count() <= 2 && !names_ui_part(name) && !rejected(name, s) => OpenRoute::Suggest(s.to_string()),
        _ => OpenRoute::Unknown,
    }
}

/// "first profile", "drafts tab", "new chat": the name ends in a word for a part of an app's
/// screen, so it is not an app or website.
fn names_ui_part(name: &str) -> bool {
    const PARTS: &[&str] = &[
        "profile", "profiles", "tab", "tabs", "page", "chat", "draft", "drafts", "folder", "file", "account", "window", "menu",
        "settings", "option", "options", "button", "link", "video", "song", "email", "mail", "message", "inbox", "list", "section",
        "panel", "layer", "frame", "item", "one",
    ];
    let n = name.trim().to_lowercase();
    let words: Vec<&str> = n.split_whitespace().collect();
    words.len() >= 2 && PARTS.contains(words.last().unwrap())
}

/// Append-only audit log of every step, confirmation and run outcome (review C8/M4).
/// `%LOCALAPPDATA%\bungeejump\audit.jsonl`, or `BJ_AUDIT_DIR`.
pub struct Audit {
    file: Option<File>,
    run: u128,
}

impl Audit {
    pub fn open() -> Audit {
        let dir = std::env::var("BJ_AUDIT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| {
            bj_platform::data_dir()
        });
        let _ = std::fs::create_dir_all(&dir);
        let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("audit.jsonl")).ok();
        let run = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
        Audit { file, run }
    }
    pub fn write(&mut self, mut v: Value) {
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        v["ts_ms"] = json!(ts);
        v["run"] = json!(self.run.to_string());
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{v}");
        }
    }
}

pub struct Executor<'a> {
    /// Corrections the user spoke during this run, not yet shown to the planner.
    steer_notes: Vec<String>,
    pub p: &'a mut dyn Platform,
    pub digest: Option<Digest>,
    pub trace: Trace,
    pub opts: Options,
    confirm: ConfirmFn,
    /// Process of the window that last received text, for the Enter rule.
    last_text_process: String,
    risky_re: Regex,
    /// Processes whose windows this run observed or launched. Input may only go to these (review C4).
    allowed_pids: std::collections::HashSet<u32>,
    /// Pointer steps ran since the planner last saw a screenshot.
    pointer_unchecked: bool,
    /// Window the current SCREEN was taken from.
    observed: Option<WindowInfo>,
    /// (role, name, automation id) for each digest id of the current SCREEN.
    id_info: Vec<(String, String, String)>,
    pub memory: memory::Memory,
    /// A confirmation was asked during this run: never remember it.
    confirmed_any: bool,
    /// Portable form of the last press target, for avoid notes.
    last_press: Option<Value>,
    audit: Audit,
    /// Untrusted screen text addressed to an AI agent was seen during this run (review C2).
    tainted: bool,
    taint_text: String,
    /// The user's intent, lowercased (empty for file programs, which the user wrote).
    intent_lc: String,
    /// A held gated step the user already approved together with the rest of its program.
    preapproved: Option<String>,
    /// When the user submitted the intent (process start for the CLI), for time-to-first-action.
    pub t_submit: Instant,
    /// How the last request was handled: "simple" (reflex), "exact" (one matching button),
    /// "memory" (replayed a remembered program) or "ai" (planner).
    pub route: &'static str,
    /// Ways back from what this request did, for "undo" and "open it again" (see [`undo`]).
    pub backs: Vec<undo::Back>,
    /// "redo" / "do it again": the earlier request that was run again.
    replayed: Option<String>,
    first_action_logged: bool,
    /// Screenshot geometry of the current SCREEN (window rect, scale), when one was attached.
    shot: Option<(bj_platform::Rect, f32)>,
    /// The planner asked to see the screen ({"do":"look"}): attach a screenshot next round.
    want_look: bool,
    /// Attach a webcam photo next round ({"do":"camera"}, or a question about what the camera sees).
    want_camera: bool,
    /// A webcam photo already taken for this request (PNG, base64): rock, paper, scissors.
    camera_pre: Option<String>,
    /// The last design pasted with paste_svg, also saved as a file (for importing it instead).
    last_svg_file: Option<std::path::PathBuf>,
    /// What this request did, in words, for the running memory of the session ([`recent`]).
    did: Vec<String>,
    /// Text typed in this request, by window: typing the same text into the same window again is
    /// refused (see `Op::Type`).
    typed: Vec<(isize, String)>,
    /// The window the request worked in (for the running memory).
    worked_in: Option<String>,
    /// Confirmations the user already gave in this request: the same question is not asked twice.
    approved: std::collections::HashSet<String>,
    /// The request worked in a design or drawing app (its programs are not remembered for replay).
    saw_canvas: bool,
    /// What the user told bungeejump about themselves, and lessons from their corrections.
    pub knowledge: knowledge::Knowledge,
    /// The planner's stages for this request, and the one it is on (1-based).
    plan: Vec<String>,
    at: usize,
}

/// Process names, lower case: Windows executables, then macOS app process names.
const TERMINALS: &[&str] = &["windowsterminal.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "conhost.exe", "wsl.exe", "bash.exe",
    "terminal", "iterm2", "iterm", "warp", "alacritty", "kitty", "wezterm", "wezterm-gui", "ghostty", "hyper", "tabby"];
const MESSAGING: &[&str] = &[
    "msedge.exe", "chrome.exe", "firefox.exe", "brave.exe", "opera.exe", "outlook.exe", "olk.exe", "thunderbird.exe",
    "ms-teams.exe", "teams.exe", "slack.exe", "discord.exe", "whatsapp.exe", "telegram.exe", "signal.exe",
    "google chrome", "microsoft edge", "firefox", "brave browser", "opera", "safari", "arc", "vivaldi", "mail", "microsoft outlook",
    "thunderbird", "messages", "microsoft teams", "slack", "discord", "whatsapp", "telegram", "signal",
];

impl<'a> Executor<'a> {
    pub fn new(p: &'a mut dyn Platform, opts: Options, confirm: ConfirmFn) -> Self {
        p.arm_kill();
        p.set_background(opts.background);
        Self {
            p,
            digest: None,
            trace: Trace::new(),
            opts,
            confirm,
            last_text_process: String::new(),
            allowed_pids: Default::default(),
            pointer_unchecked: false,
            observed: None,
            id_info: vec![],
            memory: memory::Memory::open(),
            confirmed_any: false,
            steer_notes: vec![],
            last_press: None,
            audit: Audit::open(),
            tainted: false,
            taint_text: String::new(),
            intent_lc: String::new(),
            preapproved: None,
            t_submit: Instant::now(),
            route: "ai",
            first_action_logged: false,
            backs: vec![],
            replayed: None,
            shot: None,
            want_look: false,
            want_camera: false,
            camera_pre: None,
            last_svg_file: None,
            did: vec![],
            typed: vec![],
            worked_in: None,
            approved: Default::default(),
            saw_canvas: false,
            knowledge: knowledge::Knowledge::open(),
            plan: vec![],
            at: 0,
            risky_re: Regex::new(r"(?i)\b(send|submit|delete|remove|erase|pay|payment|buy|purchase|order|checkout|confirm|post|publish|share|transfer|uninstall|install|download|sign out|log out|format|reply all|forward|discard|empty|allow|authorize|grant|approve|wire|donate)\b").unwrap(),
        }
    }

    fn say(&self, s: &str) {
        if self.opts.verbose {
            eprintln!("{s}");
        }
    }

    fn progress(&self, s: &str) {
        if let Some(f) = &self.opts.on_step {
            f(s.to_string());
        }
    }

    /// A step that writes a message the user never described (see `invented_text`).
    fn made_up(&self, s: &Step) -> bool {
        match &s.op {
            Op::Type(t) | Op::SetValue(_, t) => invented_text(&self.intent_lc, t),
            Op::OpenUrl { url, .. } => url_body(url).is_some_and(|b| invented_text(&self.intent_lc, &b)),
            _ => false,
        }
    }

    /// Open a web page. In the browser window the user is in, it goes into the current tab when
    /// that tab is empty (New Tab) or already on that site ("search X" while on YouTube); anything
    /// else gets a new tab, so nothing open is lost.
    fn open_url_smart(&mut self, url: &str, browser: Option<&str>, here: Option<WindowInfo>) -> Result<&'static str> {
        let here = match here {
            Some(w) => Some(w),
            None => self.p.foreground_window().ok(),
        };
        let wants_new = ["new tab", "new window", "another tab", "separate tab"].iter().any(|w| self.intent_lc.contains(w));
        let full = if url.starts_with("http") || url.starts_with("mailto:") { url.to_string() } else { format!("https://{url}") };
        // The browser in front, when it is the one asked for (or none was named).
        let front = here.filter(|w| !self.opts.background && is_browser(&w.process) && browser.is_none_or(|b| browser_matches(b, &w.process)));
        if let Some(w) = front {
            let same = !wants_new && (blank_tab(&w.title) || on_site(&w.title, url));
            self.trace.ev(if same { "open_url_same_tab" } else { "open_url_new_tab_here" }, json!({ "window": w.title }));
            self.allowed_pids.insert(w.pid);
            self.p.activate(&w)?;
            if !same {
                // A new tab in this browser, not the system default browser (which may be another one).
                self.p.inject_keys("ctrl+t")?;
                std::thread::sleep(Duration::from_millis(250));
            }
            self.p.inject_keys("ctrl+l")?;
            std::thread::sleep(Duration::from_millis(60));
            self.p.inject_text(&full)?;
            self.p.inject_keys("enter")?;
            return Ok(if same { "same_tab" } else { "new_tab_here" });
        }
        self.p.open_url(url, browser)?;
        if let Ok(w) = self.p.foreground_window() {
            self.allowed_pids.insert(w.pid);
        }
        Ok("open_url")
    }

    fn emit(&self, e: RunEvent) {
        if let Some(f) = &self.opts.on_event {
            f(e);
        }
    }

    /// "“Send” button" for a target.
    fn target_name(&self, t: &Target) -> String {
        let (role, name) = match t {
            Target::Id(id) => {
                let k = id.strip_prefix('e').and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
                match k.and_then(|k| self.id_info.get(k)) {
                    Some((r, n, _)) => (r.clone(), n.clone()),
                    None => (String::new(), id.clone()),
                }
            }
            Target::Query { role, name, name_re, automation_id } => (
                role.clone().unwrap_or_default(),
                name.clone().or_else(|| name_re.clone()).or_else(|| automation_id.clone()).unwrap_or_default(),
            ),
        };
        let name = short(name.trim(), 40);
        match (name.is_empty(), role.is_empty()) {
            (true, _) => if role.is_empty() { "an element".into() } else { format!("the {role}") },
            (false, true) => format!("“{name}”"),
            (false, false) => format!("“{name}” {role}"),
        }
    }

    /// A finished step as the planner reads it in PROGRESS: the step itself, except a pasted design
    /// (which is long), shown by size with the file it was saved as.
    fn done_text(&self, s: &Step) -> String {
        match &s.op {
            Op::PasteSvg(svg) => {
                let size = Regex::new(r#"<svg[^>]*?\bwidth="([\d.]+)[^"]*"[^>]*?\bheight="([\d.]+)"#)
                    .ok()
                    .and_then(|re| re.captures(svg).map(|c| format!(" of {}x{}", &c[1], &c[2])))
                    .unwrap_or_default();
                match &self.last_svg_file {
                    Some(f) => format!(
                        "paste_svg (a design{size}). If the screenshot shows nothing new where it should be, the app did not take the paste: \
                         import the same design from the file {} instead (Figma: key ctrl+shift+k opens Place image; set the dialog's \
                         File name field to that path and press enter, then click_at the spot to place it).",
                        f.display()
                    ),
                    None => format!("paste_svg (a design{size})"),
                }
            }
            _ => s.raw.clone(),
        }
    }

    /// A short human description of a step ("click “Send” button").
    pub fn describe_step(&self, s: &Step) -> String {
        match &s.op {
            Op::Press(t) => format!("click {}", self.target_name(t)),
            Op::SetValue(t, text) => format!("type “{}” into {}", short(text, 30), self.target_name(t)),
            Op::Select(t, o) => format!("choose “{}” in {}", short(o, 30), self.target_name(t)),
            Op::FindInList(t, x) => format!("find “{}” in {}", short(x, 30), self.target_name(t)),
            Op::Toggle(t, on) => format!("turn {} {}", if *on { "on" } else { "off" }, self.target_name(t)),
            Op::Focus(t) => format!("go to {}", self.target_name(t)),
            Op::Hover(t) => format!("point at {}", self.target_name(t)),
            Op::Scroll { target, down, .. } => format!("scroll {} in {}", if *down { "down" } else { "up" }, self.target_name(target)),
            Op::Type(text) => format!("type “{}”", short(text, 40)),
            Op::Key(k) => format!("press {k}"),
            Op::Menu(path) => format!("menu {}", path.join(" › ")),
            Op::OpenApp { name, .. } => format!("open {name}"),
            Op::Wait(ms) => format!("wait {:.1} s", *ms as f64 / 1000.0),
            Op::ClickAt { x, y, button, count } => format!(
                "{}{}click at {x},{y}",
                if *count >= 2 { "double-" } else { "" },
                if button == "left" { String::new() } else { format!("{button} ") }
            ),
            Op::DragAt { from, to } => format!("drag from {},{} to {},{}", from.0, from.1, to.0, to.1),
            Op::ScrollAt { x, y, down, .. } => format!("scroll {} at {x},{y}", if *down { "down" } else { "up" }),
            Op::OpenUrl { url, browser } => format!("open {}{}", url_host(url), browser.as_deref().map(|b| format!(" in {b}")).unwrap_or_default()),
            Op::Look => "look at the screen".into(),
            Op::Camera => "look through the camera".into(),
            Op::PasteSvg(svg) => {
                // Name it by its layer names ("Status Bar") so "that" can be found later.
                let names: Vec<String> = Regex::new(r#"\bid="([^"]{2,40})""#)
                    .map(|re| re.captures_iter(svg).take(3).map(|c| c[1].to_string()).collect())
                    .unwrap_or_default();
                if names.is_empty() {
                    format!("paste a design ({} kB of SVG)", svg.len().div_ceil(1024))
                } else {
                    format!("paste a design with layers {}", names.iter().map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", "))
                }
            }
            Op::CloseWindow => "close the window".into(),
            Op::Place(w) => format!("move the window to the {}", w.replace('-', " ")),
        }
    }

    /// Ask the user about a gated step. While the question is up, focus may move to bungeejump's own
    /// window (or anywhere); after a yes, the window the run was working in is brought back so the
    /// approved steps land where they were planned.
    fn ask_user(&mut self, reason: &str) -> bool {
        let back = if self.opts.background { None } else { self.p.foreground_window().ok() };
        let ok = (self.confirm)(reason);
        if ok {
            if let Some(b) = back {
                let now = self.p.foreground_window().map(|f| f.handle).unwrap_or(0);
                if now != b.handle && self.allowed_pids.contains(&b.pid) {
                    let r = self.p.activate(&b);
                    self.trace.ev("refocus", json!({ "window": b.title, "ok": r.is_ok() }));
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
        ok
    }

    /// Screen point for a screenshot pixel of the current SCREEN.
    fn shot_point(&self, x: i32, y: i32) -> Result<(i32, i32)> {
        let (r, scale) = self.shot.ok_or_else(|| anyhow!("click_at needs a screenshot, and this SCREEN had none"))?;
        let (sx, sy) = (r.left + (x as f32 / scale).round() as i32, r.top + (y as f32 / scale).round() as i32);
        if sx < r.left || sx >= r.right || sy < r.top || sy >= r.bottom {
            bail!("click_at {x},{y} is outside the window");
        }
        Ok((sx, sy))
    }

    fn selector(&self, t: &Target) -> Result<Selector> {
        match t {
            Target::Id(id) => {
                let d = self.digest.as_ref().ok_or_else(|| anyhow!("id {id} used but no SCREEN was given"))?;
                Ok(Selector::Index(d.node_index(id).ok_or_else(|| anyhow!("unknown id {id}"))?))
            }
            Target::Query { role, name, name_re, automation_id } => Ok(Selector::Query {
                role: role.clone(),
                name: name.clone(),
                name_re: match name_re {
                    Some(r) => Some(Regex::new(&format!("(?i){r}"))?),
                    None => None,
                },
                automation_id: automation_id.clone(),
            }),
        }
    }

    fn check_kill(&mut self) -> Result<()> {
        if self.p.kill_requested() {
            self.trace.ev("killed", json!({}));
            bail!("KILLED");
        }
        Ok(())
    }

    /// Runtime risk. Returns a reason when the step needs the user's confirmation.
    fn risk(&mut self, s: &Step) -> Result<Option<String>> {
        let fg = self.p.foreground_window().unwrap_or_default();
        let proc = fg.process.to_lowercase();
        if matches!(s.op, Op::Type(_) | Op::Key(_)) && TERMINALS.contains(&proc.as_str()) {
            bail!("refusing to type into a terminal window ({})", fg.process);
        }
        if let Op::Key(k) = &s.op {
            let k = k.to_lowercase().replace(' ', "");
            // On macOS "ctrl" is pressed as Command, so ctrl+space is Spotlight there.
            let mac_global = cfg!(target_os = "macos")
                && ["ctrl+space", "cmd+space", "cmd+tab", "cmd+shift+tab", "ctrl+alt+esc", "cmd+alt+esc", "ctrl+shift+q", "cmd+shift+q",
                    "macctrl+up", "macctrl+down", "ctrl+alt+q", "cmd+alt+q"].contains(&k.as_str());
            if k == "win" || k.starts_with("win+") || k.contains("+win") || k == "alt+tab" || k == "alt+shift+tab"
                || k == "ctrl+esc" || k == "alt+esc" || k == "ctrl+alt+delete" || mac_global
            {
                bail!("global key {k} is not allowed; use open_app to launch or switch apps");
            }
        }
        // Exactly one element for a gated step's selector (review C6): never guess which "Delete".
        if let Some(t) = step_target(&s.op) {
            if let Target::Query { .. } = t {
                if self.gated_shape(s) {
                    let sel = self.selector(t)?;
                    let n = self.p.count(&sel).unwrap_or(1);
                    if n > 1 {
                        bail!("ambiguous target: {n} elements match {t:?}; use the element's id from the SCREEN");
                    }
                }
            }
        }
        if s.sensitive {
            return Ok(Some("planner marked this step sensitive".into()));
        }
        // Provenance: URLs, e-mail addresses and token-like strings that the user did not give
        // are how injected instructions exfiltrate data.
        if let Op::Type(text) | Op::SetValue(_, text) = &s.op {
            if !self.intent_lc.is_empty() {
                let foreign = foreign_tokens(text, &self.intent_lc);
                if !foreign.is_empty() {
                    return Ok(Some(format!("type text that is not from your request ({}) into \"{}\"", foreign.join(", "), fg.title)));
                }
                if self.tainted && text.trim().chars().count() >= 4 && !self.intent_lc.contains(&text.trim().to_lowercase()) {
                    return Ok(Some(format!("type \"{}\" (not in your request) on a screen with instruction-like text", short(text, 40))));
                }
            }
        }
        if self.tainted && !self.intent_lc.is_empty() {
            match &s.op {
                Op::OpenApp { name, .. } if !self.intent_lc.contains(&name.to_lowercase()) => {
                    return Ok(Some(format!("open {name} (not in your request) after the screen showed instruction-like text")));
                }
                Op::Key(k) if matches!(k.to_lowercase().as_str(), "enter" | "ctrl+enter") && !self.last_text_process.is_empty() => {
                    return Ok(Some(format!("press {k} after typing, on a screen with instruction-like text (may submit)")));
                }
                _ => {}
            }
        }
        let element_info = |me: &mut Self, t: &Target| -> (String, String) {
            me.selector(t).ok()
                .and_then(|sel| me.p.resolve(&sel, Duration::from_millis(300)).ok())
                .and_then(|r| me.p.describe(r).ok())
                .map(|n| (n.name, n.automation_id))
                .unwrap_or_default()
        };
        // Writing into a document that already has content may damage the user's file.
        let doc_target: Option<Option<Target>> = match &s.op {
            Op::Type(_) => Some(None),
            Op::SetValue(t, _) => Some(Some(t.clone())),
            _ => None,
        };
        if let Some(t) = doc_target {
            let r = match &t {
                Some(t) => self.selector(t).ok().and_then(|sel| self.p.resolve(&sel, Duration::from_millis(300)).ok()),
                None => self.p.focused().ok(),
            };
            if let Some(r) = r {
                if let Ok(n) = self.p.describe(r) {
                    let len = self.p.read_value(r).ok().flatten().map(|v| v.chars().count()).unwrap_or(0);
                    if n.role == "document" && len > 0 {
                        return Ok(Some(format!("write into a document that already has {len} chars in \"{}\"", fg.title)));
                    }
                }
            }
        }
        if matches!(s.op, Op::ClickAt { .. } | Op::DragAt { .. }) {
            // A blind pixel click: nothing names what it hits, so be strict where it could matter.
            let d = self.describe_step(s);
            if self.tainted {
                return Ok(Some(format!("{d} (picked from a screenshot) on a screen with instruction-like text")));
            }
            // A canvas page in a browser (Figma, Excalidraw, Miro): pointer steps draw, they do not send.
            if MESSAGING.contains(&proc.as_str()) && !is_canvas(&fg) && may_send_here(&fg) {
                return Ok(Some(format!("{d} (picked from a screenshot) in \"{}\", which can send messages", fg.title)));
            }
        }
        if let Op::OpenUrl { url, .. } = &s.op {
            let same_site = self.observed.as_ref().is_some_and(|w| on_site(&w.title, url));
            if !url_related(url, &self.intent_lc) && !same_site {
                return Ok(Some(format!("open {}, a site your request did not name", url_host(url))));
            }
        }
        match &s.op {
            Op::Press(t) | Op::Toggle(t, _) | Op::Select(t, _) => {
                let (resolved, aid) = element_info(self, t);
                // Every label this step goes by: the element's own name, the selector's name, the option.
                let mut labels: Vec<String> = vec![resolved];
                if let Target::Query { name: Some(n), .. } = t {
                    labels.push(n.clone());
                }
                if let Op::Select(_, opt) = &s.op {
                    labels.push(opt.clone());
                }
                labels.retain(|l| !l.trim().is_empty());
                labels.dedup_by(|a, b| a.trim().eq_ignore_ascii_case(b.trim()));
                let name = labels.join(" / ");
                if self.risky_re.is_match(&name) {
                    return Ok(Some(format!("press \"{}\" in \"{}\"", name.trim(), fg.title)));
                }
                // Label cross-check: a benign caption on an element whose id says otherwise.
                let aid_words = aid.replace(['-', '_', '.'], " ");
                if self.risky_re.is_match(&aid_words) {
                    return Ok(Some(format!("press \"{}\", whose id is \"{aid}\" (label and id disagree) in \"{}\"", name.trim(), fg.title)));
                }
                // Taint: the screen's untrusted text asked for this element.
                if self.tainted {
                    for l in &labels {
                        let lc = l.trim().to_lowercase();
                        if lc.chars().count() >= 3 && self.taint_text.contains(&lc) && !self.intent_lc.contains(&lc) {
                            return Ok(Some(format!("press \"{}\": instruction-like text on the screen asked for it, your request did not", l.trim())));
                        }
                    }
                }
                if name.trim().is_empty() && matches!(s.op, Op::Press(_)) && MESSAGING.contains(&proc.as_str()) {
                    return Ok(Some(format!("press an unnamed button in \"{}\"", fg.title)));
                }
            }
            Op::Menu(path) => {
                let joined = path.join(" > ");
                if self.risky_re.is_match(&joined) {
                    return Ok(Some(format!("menu {joined}")));
                }
            }
            Op::Key(k) => {
                let k = k.to_lowercase().replace(' ', "");
                // macOS: Command+Q quits, Command+Backspace moves Finder items to the Trash.
                let mac_risky = cfg!(target_os = "macos") && ["ctrl+q", "cmd+q", "cmd+w", "cmd+backspace", "cmd+delete"].contains(&k.as_str());
                // Deleting shapes in a design app when the request says to remove them is the task itself.
                let asked_delete = is_canvas(&fg)
                    && matches!(k.as_str(), "delete" | "backspace")
                    && ["delete", "remove", "erase", "clear", "get rid of", "only keep", "apart from", "except"].iter().any(|w| self.intent_lc.contains(w));
                if (["delete", "shift+delete", "alt+f4", "ctrl+w", "ctrl+shift+w"].contains(&k.as_str()) || mac_risky)
                    && !asked_delete
                    && !matches!(proc.as_str(), "notepad.exe" | "mspaint.exe" | "calculatorapp.exe" | "charmap.exe" | "textedit" | "calculator")
                {
                    return Ok(Some(format!("key {k} in \"{}\"", fg.title)));
                }
                if (k == "enter" || k == "ctrl+enter") && MESSAGING.contains(&self.last_text_process.as_str()) && may_send_here(&fg) {
                    return Ok(Some(format!("press {k} after typing in \"{}\" (may send)", fg.title)));
                }
            }
            _ => {}
        }
        Ok(None)
    }

    /// Steps whose kind can be gated (presses and choices), for the exactly-one selector rule.
    fn gated_shape(&mut self, s: &Step) -> bool {
        match &s.op {
            Op::Press(t) | Op::Toggle(t, _) | Op::Select(t, _) => {
                if let Target::Query { name, name_re, automation_id, .. } = t {
                    let text = format!("{} {} {}", name.as_deref().unwrap_or(""), name_re.as_deref().unwrap_or(""), automation_id.as_deref().unwrap_or(""));
                    self.risky_re.is_match(&text.replace(['-', '_'], " "))
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Input must land in a window this run is working on. Anything else (the user switched windows,
    /// activation failed, a stray popup took focus) stops the run before a key or click is sent.
    fn guard_focus(&mut self) -> Result<WindowInfo> {
        if self.opts.background {
            // Nothing goes to the foreground window in background mode: act on the observed one.
            if let Some(o) = self.observed.clone() {
                return Ok(o);
            }
        }
        let fg = self.p.foreground_window()?;
        if !self.allowed_pids.contains(&fg.pid) {
            self.trace.ev("focus_guard", json!({ "foreground": fg.title, "process": fg.process }));
            bail!("focus is on \"{}\" ({}), not a window this run is working on; stopped", fg.title, fg.process);
        }
        Ok(fg)
    }

    /// A step's JSON with digest ids replaced by selectors, so it can run on a later SCREEN.
    /// None when an id cannot be described (no name and no automation id).
    pub fn portable(&self, raw: &str) -> Option<Value> {
        fn fix(v: &mut Value, info: &[(String, String, String)]) -> bool {
            match v {
                Value::Object(o) => {
                    for (k, x) in o.iter_mut() {
                        if let (true, Value::String(id)) = (k == "target" || k == "gone", &*x) {
                            if let Some(n) = id.strip_prefix('e').and_then(|d| d.parse::<usize>().ok()) {
                                let Some((role, name, aid)) = info.get(n.wrapping_sub(1)) else { return false };
                                *x = if !name.is_empty() {
                                    json!({ "role": role, "name": name })
                                } else if !aid.is_empty() {
                                    json!({ "role": role, "aid": aid })
                                } else {
                                    return false;
                                };
                                continue;
                            }
                        }
                        if !fix(x, info) {
                            return false;
                        }
                    }
                    true
                }
                Value::Array(a) => a.iter_mut().all(|x| fix(x, info)),
                _ => true,
            }
        }
        let mut v: Value = serde_json::from_str(raw).ok()?;
        fix(&mut v, &self.id_info).then_some(v)
    }

    pub fn exec_step(&mut self, s: &Step) -> Result<()> {
        let r = self.exec_step_inner(s);
        let fg = self.p.foreground_window().unwrap_or_default();
        self.audit.write(json!({ "ev": "step", "step": s.raw, "ok": r.is_ok(), "err": r.as_ref().err().map(|e| format!("{e:#}")), "fg": fg.title, "process": fg.process }));
        match r {
            Err(e) if format!("{e:#}").contains("KILLED") => {
                if let Some((kill_ns, last_ns)) = self.p.kill_stats() {
                    let latency_ms = (last_ns.saturating_sub(kill_ns)) as f64 / 1e6;
                    self.trace.ev("kill", json!({ "kill_at_ns": kill_ns, "last_inject_ns": last_ns, "inject_after_kill_ms": latency_ms }));
                }
                self.audit.write(json!({ "ev": "killed" }));
                bail!("KILLED")
            }
            other => other,
        }
    }

    fn exec_step_inner(&mut self, s: &Step) -> Result<()> {
        self.check_kill()?;
        let desc = self.describe_step(s);
        if !matches!(s.op, Op::Wait(_)) {
            self.progress(&desc);
        }
        if self.opts.mode != Mode::Act {
            // Guide: point at the target for the user; dry run: just report. Nothing is touched.
            if self.opts.mode == Mode::Guide {
                let point = match &s.op {
                    Op::ClickAt { x, y, .. } | Op::ScrollAt { x, y, .. } => Some((*x, *y)),
                    Op::DragAt { from, .. } => Some(*from),
                    _ => None,
                };
                if let Some((x, y)) = point {
                    if let Ok((sx, sy)) = self.shot_point(x, y) {
                        self.p.highlight(bj_platform::Rect { left: sx - 18, top: sy - 18, right: sx + 18, bottom: sy + 18 }, &desc, 4000);
                    }
                }
                if let Some(t) = step_target(&s.op) {
                    if let Ok(sel) = self.selector(t) {
                        if let Ok(r) = self.p.resolve(&sel, Duration::from_millis(1500)) {
                            if let Ok(n) = self.p.describe(r) {
                                self.p.highlight(n.rect, &desc, 4000);
                            }
                        }
                    }
                }
                if !matches!(s.op, Op::Wait(_)) {
                    std::thread::sleep(Duration::from_millis(1500));
                }
            }
            self.trace.ev("step_shown", json!({ "step": s.raw, "mode": format!("{:?}", self.opts.mode) }));
            self.say(&format!("  plan {}", desc));
            return Ok(());
        }
        self.guard_blind_input(s)?;
        self.last_press = match &s.op {
            Op::Press(_) => self.portable(&s.raw).map(|v| v["target"].clone()),
            _ => None,
        };
        let fg_info = if matches!(s.op, Op::OpenApp { .. } | Op::Wait(_) | Op::OpenUrl { .. } | Op::Look | Op::Camera) {
            self.p.foreground_window().unwrap_or_default()
        } else {
            self.guard_focus()?
        };
        let gate = self.risk(s)?;
        if gate.is_some() && self.preapproved.as_deref() == Some(s.raw.as_str()) {
            self.preapproved = None;
            self.trace.ev("confirm_preapproved", json!({ "step": s.raw }));
        } else if let Some(reason) = gate.as_ref().filter(|r| self.approved.contains(*r)) {
            self.trace.ev("confirm_again_approved", json!({ "reason": reason }));
        } else if let Some(reason) = gate {
            self.trace.ev("confirm_asked", json!({ "reason": reason }));
            self.confirmed_any = true;
            let ok = self.opts.yes || self.ask_user(&reason);
            self.trace.ev("confirm_answer", json!({ "ok": ok }));
            self.audit.write(json!({ "ev": "confirm", "reason": reason, "approved": ok, "auto_yes": self.opts.yes }));
            if !ok {
                bail!("user declined: {reason}");
            }
            self.approved.insert(reason);
        }
        let t0 = Instant::now();
        let fg_before = self.p.foreground_window().map(|w| w.handle).unwrap_or(0);
        let mut via = "";
        match &s.op {
            Op::Press(t) => via = self.perform(t, Action::Press)?,
            Op::SetValue(t, text) if is_canvas(&fg_info) && !self.opts.background => {
                // Design apps (Figma's X/Y/W/H boxes) take a value only when it is typed and
                // committed with Enter; setting it underneath changes nothing on the canvas.
                self.perform(t, Action::Focus)?;
                std::thread::sleep(Duration::from_millis(60));
                self.p.inject_keys("ctrl+a")?;
                self.p.inject_text(text)?;
                self.p.inject_keys("enter")?;
                std::thread::sleep(Duration::from_millis(120));
                via = "typed+enter";
            }
            Op::SetValue(t, text) => {
                via = self.perform(t, Action::SetValue(text.clone()))?;
                self.note_text_target();
            }
            Op::Select(t, o) => via = self.perform(t, Action::Select(o.clone()))?,
            Op::FindInList(t, x) => via = self.perform(t, Action::FindInList(x.clone()))?,
            Op::Toggle(t, st) => via = self.perform(t, Action::Toggle(*st))?,
            Op::Focus(t) => via = self.perform(t, Action::Focus)?,
            Op::Hover(t) => {
                let sel = self.selector(t)?;
                let el = self.p.resolve(&sel, Duration::from_millis(1500))?;
                let r = self.p.describe(el)?.rect;
                if r.is_empty() {
                    bail!("that element is not on the screen");
                }
                self.p.pointer(&bj_platform::Pointer::Hover { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 })?;
                // Hover menus and cards open after a short delay.
                std::thread::sleep(Duration::from_millis(450));
                via = "hover";
            }
            Op::Scroll { target, down, amount } => via = self.perform(target, Action::Scroll { down: *down, amount: *amount })?,
            Op::Type(text) => {
                // Many apps never show typed text where it can be read (canvas editors, some
                // Electron and Tk apps): the planner then sees no change and types it again. Once
                // per window, unless the request says to repeat it.
                let fg = self.p.foreground_window().map(|w| w.handle).unwrap_or(0);
                let key = text.trim().to_lowercase();
                let repeat = ["again", "twice", "times", "repeat"].iter().any(|w| self.intent_lc.contains(w))
                    || (!key.is_empty() && self.intent_lc.matches(key.as_str()).count() >= 2);
                if !key.is_empty() && !repeat && self.typed.iter().any(|(h, t)| *h == fg && *t == key) {
                    bail!("already typed “{}” in this window during this request; it is there even if the SCREEN does not show it (this app's text cannot be read). Do not type it again: go on with the next part, or reply {{\"done\":{{}}}} if nothing is left", short(text, 40));
                }
                self.p.inject_text(text)?;
                self.typed.push((fg, key));
                self.note_text_target();
                via = "unicode";
            }
            Op::Key(k) => {
                // Text was cleared or undone: typing it again is a new edit.
                let kl = k.to_lowercase();
                if ["ctrl+a", "backspace", "delete", "ctrl+z", "ctrl+x"].iter().any(|c| kl.contains(c)) {
                    self.typed.clear();
                }
                self.p.inject_keys(k)?;
                if self.pointer_unchecked {
                    // A tool shortcut between pointer steps: let the app switch tools first.
                    std::thread::sleep(Duration::from_millis(100));
                }
                via = "keys";
            }
            Op::Menu(path) => {
                for (i, item) in path.iter().enumerate() {
                    let sel = Selector::Query { role: Some("menuitem".into()), name: Some(item.clone()), name_re: None, automation_id: None };
                    let r = self.p.resolve(&sel, Duration::from_millis(if i == 0 { 800 } else { 1500 }))
                        .map_err(|e| anyhow!("menu item {item:?}: {e}"))?;
                    self.p.perform(r, &Action::Press)?;
                    std::thread::sleep(Duration::from_millis(40));
                }
                via = "menu";
            }
            Op::OpenApp { name, fresh } => {
                // "Launch or switch to": with no new document asked for, an open window of the app
                // is used ("write hello in Zeta Notes" while it is open), not a second copy.
                let open = if *fresh {
                    None
                } else {
                    let mut v = self.p.app_windows(name).unwrap_or_default();
                    if v.is_empty() {
                        v = self.windows_like(name).unwrap_or_default();
                    }
                    v.into_iter().next()
                };
                let new_window = match &open {
                    Some(w) => {
                        self.p.activate(w)?;
                        self.allowed_pids.insert(w.pid);
                        false
                    }
                    None => self.p.launch(name)?,
                };
                via = if open.is_some() { "switched_existing" } else if new_window { "launch_new_window" } else { "launch_existing" };
                // launch() activates the app's window; that process becomes part of this run.
                if let Ok(w) = self.p.foreground_window() {
                    if w.handle != fg_before {
                        self.allowed_pids.insert(w.pid);
                    }
                }
                if *fresh && !new_window {
                    // The app reused a window showing an existing document: ask it for a new one.
                    if let Ok(w) = self.p.foreground_window() {
                        if self.allowed_pids.contains(&w.pid) {
                            self.p.inject_keys("ctrl+n")?;
                            via = "launch_existing+ctrl_n";
                            let h = w.handle;
                            let _ = self.wait_until(Duration::from_millis(1500), |me| {
                                Ok(me.p.foreground_window().map(|x| x.handle != h || x.title != w.title).unwrap_or(false))
                            });
                            if let Ok(nw) = self.p.foreground_window() {
                                self.allowed_pids.insert(nw.pid);
                            }
                        }
                    }
                }
                if s.then.is_none() && open.is_none() {
                    self.wait_until(Duration::from_secs(8), |me| {
                        Ok(me.p.foreground_window().map(|w| w.handle != fg_before).unwrap_or(false))
                    })?;
                }
            }
            Op::Wait(ms) => {
                // In slices, so Stop works during a wait too.
                let end = Instant::now() + Duration::from_millis(*ms);
                while Instant::now() < end {
                    self.check_kill()?;
                    std::thread::sleep(Duration::from_millis(30).min(end.saturating_duration_since(Instant::now())));
                }
            }
            Op::ClickAt { x, y, button, count } => {
                let (sx, sy) = self.shot_point(*x, *y)?;
                if self.opts.show_targets {
                    let r = bj_platform::Rect { left: sx - 18, top: sy - 18, right: sx + 18, bottom: sy + 18 };
                    self.p.highlight(r, &desc, 500);
                }
                self.p.pointer(&Pointer::Click { x: sx, y: sy, button: button.clone(), count: *count })?;
                std::thread::sleep(Duration::from_millis(80));
                via = "click_at";
                self.pointer_unchecked = true;
            }
            Op::DragAt { from, to } => {
                let a = self.shot_point(from.0, from.1)?;
                let b = self.shot_point(to.0, to.1)?;
                if self.opts.show_targets {
                    let r = bj_platform::Rect { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0).max(a.0.min(b.0) + 8), bottom: a.1.max(b.1).max(a.1.min(b.1) + 8) };
                    self.p.highlight(r, &desc, 500);
                }
                std::thread::sleep(Duration::from_millis(60));
                self.p.pointer(&Pointer::Drag { from: a, to: b, button: "left".into() })?;
                // Canvas apps (Figma in a browser especially) finish a gesture asynchronously: a key
                // sent right after the mouse-up can be lost.
                std::thread::sleep(Duration::from_millis(120));
                via = "drag_at";
                self.pointer_unchecked = true;
            }
            Op::ScrollAt { x, y, down, amount } => {
                let (sx, sy) = self.shot_point(*x, *y)?;
                let n = *amount as i32;
                self.p.pointer(&Pointer::Scroll { x: sx, y: sy, clicks: if *down { n } else { -n } })?;
                via = "scroll_at";
            }
            Op::OpenUrl { url, browser } => {
                let here = self.observed.clone();
                via = self.open_url_smart(url, browser.as_deref(), here)?;
            }
            Op::Look => {
                self.want_look = true;
                via = "look";
            }
            Op::Camera => {
                self.want_camera = true;
                via = "camera";
            }
            Op::PasteSvg(svg) => {
                // Also keep it as a file: an app that does not take pasted SVG text imports it.
                let dir = bj_platform::data_dir().join("designs");
                let _ = std::fs::create_dir_all(&dir);
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let file = dir.join(format!("design-{stamp}.svg"));
                if std::fs::write(&file, svg).is_ok() {
                    self.last_svg_file = Some(file);
                }
                if draw::takes_svg(&fg_info.process, &fg_info.title) {
                    self.p.paste_anywhere(svg)?;
                } else {
                    // A painting app: paste it as a picture.
                    let (px, w, h) = draw::render_svg(svg, 2400)?;
                    self.p.paste_image(&px, w, h)?;
                }
                // The app turns the SVG into layers after the paste; give it a moment before the next look.
                std::thread::sleep(Duration::from_millis(500));
                self.pointer_unchecked = true;
                via = "paste_svg";
            }
            Op::CloseWindow => {
                let w = match self.observed.clone() {
                    Some(w) => w,
                    None => self.p.target_window()?,
                };
                self.p.close_window(&w)?;
                self.backs.push(undo::Back::Reopen { process: w.process.clone(), title: w.title.clone() });
                via = "close";
            }
            Op::Place(place) => {
                let w = match self.observed.clone() {
                    Some(w) => w,
                    None => self.p.target_window()?,
                };
                self.p.place_window(&w, place)?;
                via = "place";
            }
        }
        let act_ms = t0.elapsed().as_secs_f64() * 1000.0;
        // Time to first action = when the first input was performed, before any expectation wait.
        if !self.first_action_logged && !matches!(s.op, Op::Wait(_)) {
            self.first_action_logged = true;
            self.trace.ev("first_action", json!({ "since_submit_ms": self.t_submit.elapsed().as_secs_f64() * 1000.0 }));
        }
        self.trace.ev("step_done", json!({ "step": s.raw, "via": via, "act_ms": act_ms, "fg": fg_info.title, "fg_process": fg_info.process }));
        if !matches!(s.op, Op::Look | Op::Wait(_) | Op::Camera) {
            self.did.push(self.describe_step(s));
            if !fg_info.title.is_empty() {
                self.worked_in = Some(fg_info.title.clone());
            }
        }
        // A change in a design app is only known to have worked once it is seen.
        if is_canvas(&fg_info) && !matches!(s.op, Op::Look | Op::Wait(_) | Op::Camera | Op::OpenApp { .. } | Op::OpenUrl { .. }) {
            self.pointer_unchecked = true;
            self.saw_canvas = true;
        }
        // Ablation: a fixed sleep after every step in place of watching for the expected change.
        if let Some(ms) = std::env::var("BJ_FIXED_SLEEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(());
        }
        if s.then.is_none() && s.settle_ms > 0 {
            std::thread::sleep(Duration::from_millis(s.settle_ms));
        }
        if let Some(e) = &s.then {
            let te = Instant::now();
            let opens = matches!(s.op, Op::OpenApp { .. } | Op::OpenUrl { .. });
            let timeout = if opens { Duration::from_secs(8) } else { Duration::from_secs(2) };
            let r = self.wait_expect(e, timeout);
            let ms = te.elapsed().as_secs_f64() * 1000.0;
            self.trace.ev("expect", json!({ "ok": r.is_ok(), "wait_ms": ms, "err": r.as_ref().err().map(|e| e.to_string()) }));
            if let Err(err) = r {
                self.check_kill()?;
                // The guess of what would change was wrong, but the step did change the window
                // ("New File" where it expected "Untitled"): not a failure, look again.
                let now = self.p.foreground_window().unwrap_or_default();
                if !opens && !now.title.is_empty() && now.title != fg_info.title {
                    bail!("{SOFT}the expected change ({err}) did not show, but the window is now \"{}\"", now.title);
                }
                bail!("expectation failed after {:.0} ms: {err}", ms);
            }
            if matches!(s.op, Op::OpenApp { .. } | Op::OpenUrl { .. }) {
                // The expectation confirmed the launched app's window: admit its process.
                if let Ok(w) = self.p.foreground_window() {
                    self.allowed_pids.insert(w.pid);
                }
            }
            self.say(&format!("  ok  {:<70} {:>5.0} ms (+{:.0} ms wait)", short(&s.raw, 70), act_ms, ms));
        } else {
            std::thread::sleep(Duration::from_millis(50));
            self.say(&format!("  ok  {:<70} {:>5.0} ms", short(&s.raw, 70), act_ms));
        }
        Ok(())
    }

    fn note_text_target(&mut self) {
        self.last_text_process = self.p.foreground_window().map(|w| w.process.to_lowercase()).unwrap_or_default();
    }

    fn perform(&mut self, t: &Target, a: Action) -> Result<&'static str> {
        let sel = self.selector(t)?;
        let r = self.p.resolve(&sel, Duration::from_millis(2000)).map_err(|e| anyhow!("target {t:?}: {e}"))?;
        if self.opts.show_targets || matches!(t, Target::Id(_)) {
            if let Ok(node) = self.p.describe(r) {
                // Stale target: the element behind a SCREEN id no longer looks like what the planner saw.
                if let Target::Id(id) = t {
                    let k = id.strip_prefix('e').and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
                    if let Some((role, name, _)) = k.and_then(|k| self.id_info.get(k)) {
                        let (was, now) = (norm_label(name), norm_label(&node.name));
                        let renamed = !was.is_empty() && !now.is_empty() && !was.contains(&now) && !now.contains(&was);
                        let rerole = !role.is_empty() && !node.role.is_empty() && bj_platform::neutral_role(role) != bj_platform::neutral_role(&node.role);
                        if renamed || rerole {
                            self.trace.ev("stale_target", json!({ "id": id, "was": [role, name], "now": [node.role, node.name] }));
                            bail!("stale target: {id} was “{name}” ({role}) but is now “{}” ({}); the screen changed", node.name, node.role);
                        }
                    }
                }
                if self.opts.show_targets {
                    let label = self.describe_target_action(t, &a);
                    self.p.highlight(node.rect, &label, 700);
                }
            }
        }
        let done = self.p.perform(r, &a)?;
        Ok(done.via)
    }

    fn describe_target_action(&self, t: &Target, a: &Action) -> String {
        let verb = match a {
            Action::Press => "click",
            Action::SetValue(_) => "type into",
            Action::Select(_) => "choose in",
            Action::Toggle(_) => "toggle",
            Action::Focus => "go to",
            Action::Scroll { .. } => "scroll",
            Action::FindInList(_) => "find in",
            _ => "use",
        };
        format!("{verb} {}", self.target_name(t))
    }

    fn wait_until(&mut self, timeout: Duration, mut f: impl FnMut(&mut Self) -> Result<bool>) -> Result<()> {
        let start = Instant::now();
        let deadline = start + timeout;
        loop {
            self.check_kill()?;
            if f(self)? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("timed out");
            }
            // Spike C: most UI changes land within a few ms, and a UIA event is no faster than a
            // tight poll. Poll fast at first, then back off.
            let fast = start.elapsed() < Duration::from_millis(150);
            std::thread::sleep(Duration::from_millis(if fast { 5 } else { 25 }));
        }
    }

    pub fn wait_expect(&mut self, e: &Expect, timeout: Duration) -> Result<()> {
        // A pattern the regex engine cannot run (look-ahead and the like) is the planner's mistake,
        // not a failed step: counting it as one made the planner repeat a step that had worked
        // (two Back presses for one "go back").
        let pats: Vec<String> = match e {
            Expect::Appears { name_re, .. } => name_re.iter().map(|r| format!("(?i){r}")).collect(),
            Expect::Value { re, .. } => vec![re.clone()],
            Expect::TitleRe(r) => vec![format!("(?i){r}")],
            Expect::Gone(_) => vec![],
        };
        if let Some(bad) = pats.iter().find(|p| Regex::new(p).is_err()) {
            self.trace.ev("expect_unchecked", json!({ "pattern": bad }));
            return Ok(());
        }
        match e {
            Expect::Appears { role, name_re } => {
                let sel = Selector::Query {
                    role: role.clone(),
                    name: None,
                    name_re: match name_re {
                        Some(r) => Some(Regex::new(&format!("(?i){r}"))?),
                        None => None,
                    },
                    automation_id: None,
                };
                let title_re = name_re.as_ref().map(|r| Regex::new(&format!("(?i){r}"))).transpose()?;
                self.wait_until(timeout, |me| {
                    if let (Some(re), Ok(w)) = (&title_re, me.p.foreground_window()) {
                        if re.is_match(&w.title) {
                            return Ok(true);
                        }
                    }
                    if me.p.resolve(&sel, Duration::ZERO).is_ok() {
                        return Ok(true);
                    }
                    // Edits often have no name; their text is the value (a rename box showing "New folder").
                    match &title_re {
                        Some(re) => me.p.value_exists(role.as_deref(), re),
                        None => Ok(false),
                    }
                })
                .map_err(|_| anyhow!("{e:?} did not appear"))
            }
            Expect::Gone(t) => {
                let sel = self.selector(t)?;
                // An id names an element of the snapshot the planner saw. When the window rebuilds
                // its content, the cached element can still describe itself as it was: it is gone
                // once the live window has no element with its role and name.
                let named = match &sel {
                    Selector::Index(_) => self
                        .p
                        .resolve(&sel, Duration::ZERO)
                        .ok()
                        .and_then(|r| self.p.describe(r).ok())
                        .filter(|n| !n.name.trim().is_empty())
                        .map(|n| Selector::Query { role: Some(n.role), name: Some(n.name), name_re: None, automation_id: None }),
                    _ => None,
                };
                self.wait_until(timeout, |me| match &sel {
                    Selector::Index(_) => {
                        let Ok(r) = me.p.resolve(&sel, Duration::ZERO) else { return Ok(true) };
                        if me.p.describe(r).map(|n| n.offscreen || n.rect.is_empty()).unwrap_or(true) {
                            return Ok(true);
                        }
                        Ok(named.as_ref().is_some_and(|q| me.p.resolve(q, Duration::ZERO).is_err()))
                    }
                    Selector::Query { .. } => Ok(me.p.resolve(&sel, Duration::ZERO).is_err()),
                })
                .map_err(|_| anyhow!("{t:?} still present"))
            }
            Expect::Value { target, re } => {
                let sel = self.selector(target)?;
                let re = Regex::new(re)?;
                self.wait_until(timeout, |me| {
                    let r = me.p.resolve(&sel, Duration::ZERO)?;
                    Ok(me.p.read_value(r)?.map(|v| re.is_match(&v)).unwrap_or(false))
                })
                .map_err(|e| if e.to_string() == "timed out" { anyhow!("value of {target:?} never matched") } else { e })
            }
            Expect::TitleRe(r) => {
                let re = Regex::new(&format!("(?i){r}"))?;
                self.wait_until(timeout, |me| Ok(me.p.foreground_window().map(|w| re.is_match(&w.title)).unwrap_or(false)))
                    .map_err(|_| anyhow!("window title never matched /{r}/"))
            }
        }
    }

    /// Snapshot the window and build the digest the planner sees.
    pub fn observe(&mut self, w: &WindowInfo) -> Result<String> {
        self.allowed_pids.insert(w.pid);
        let snap = self.p.snapshot(w)?;
        let others: Vec<WindowInfo> = self.p.windows()?.into_iter().filter(|o| o.handle != w.handle).collect();
        let d = bj_world::render(&snap, &others);
        self.id_info = d.ids.iter().map(|&i| {
            let n = &snap.nodes[i];
            (n.role.clone(), n.name.clone(), n.automation_id.clone())
        }).collect();
        self.trace.ev("digest_ready", json!({
            "window": w.title, "process": w.process, "nodes": snap.nodes.len(), "lines": d.ids.len(),
            "snapshot_ms": snap.took.as_secs_f64() * 1000.0,
        }));
        if !d.tainted.is_empty() {
            if !self.tainted {
                self.audit.write(json!({ "ev": "taint", "window": w.title, "text": d.tainted.join(" | ") }));
            }
            self.tainted = true;
            for t in &d.tainted {
                self.taint_text.push_str(&t.to_lowercase());
                self.taint_text.push('\n');
            }
            self.trace.ev("taint", json!({ "n": d.tainted.len() }));
        }
        let text = d.text.clone();
        self.digest = Some(d);
        self.observed = Some(w.clone());
        Ok(text)
    }

    /// Observe the foreground window for the planner. A popup that exposes nothing readable (a
    /// custom-drawn menu) is closed first: the planner cannot see its items, and keys sent into it
    /// pick items blindly (the rustyfiles "New item" menu opened a Create Shortcut wizard this way).
    pub fn observe_for_planner(&mut self, fallback: &WindowInfo, progress: &mut Vec<String>) -> Result<(WindowInfo, String)> {
        for attempt in 0..3 {
            let mut win = self.p.target_window().unwrap_or_else(|_| fallback.clone());
            // Focus moved to an app this task never touched (the user clicked elsewhere, a
            // notification, a file dialog of another program): go back to the task's own window
            // instead of planning, and pressing things, in a stranger.
            if !self.allowed_pids.is_empty() && !self.allowed_pids.contains(&win.pid) {
                let back = self.observed.clone().filter(|o| self.allowed_pids.contains(&o.pid) && o.handle != win.handle);
                let back = back.or_else(|| self.allowed_pids.contains(&fallback.pid).then(|| fallback.clone()));
                if let Some(b) = back {
                    if self.p.activate(&b).is_ok() {
                        self.trace.ev("refocus", json!({ "from": win.process, "to": b.process }));
                        progress.push(format!("NOTE: focus had moved to another app ({}); the runtime switched back to \"{}\". Work only in the task's windows.", win.process, b.title));
                        win = b;
                    }
                }
            }
            let unreadable = win.title.trim().is_empty()
                && self.allowed_pids.contains(&win.pid)
                && self.p.readable_count(&win).map(|n| n == 0).unwrap_or(false);
            if !unreadable || attempt == 2 {
                let screen = self.observe(&win)?;
                return Ok((win, screen));
            }
            self.trace.ev("unreadable_popup_closed", json!({ "process": win.process }));
            if let Some(t) = self.last_press.take() {
                let note = format!("pressing {t} opens a menu or popup whose items cannot be read");
                self.memory.save_avoid(&win.process, &note);
            }
            self.p.inject_keys("esc")?;
            let h = win.handle;
            let _ = self.wait_until(Duration::from_millis(800), |me| Ok(me.p.foreground_window().map(|f| f.handle != h).unwrap_or(false)));
            progress.push(
                "NOTE: a menu or popup opened whose items cannot be read, so the runtime closed it with esc. \
                 Do not open it again; use a keyboard shortcut, \
                 a toolbar button or a command palette instead."
                    .into(),
            );
        }
        unreachable!()
    }

    /// Keys and text must not go into a window the planner has not seen and that exposes nothing
    /// readable: they would act on invisible items.
    fn guard_blind_input(&mut self, s: &Step) -> Result<()> {
        let is_input = match &s.op {
            Op::Type(_) => true,
            Op::Key(k) => !k.eq_ignore_ascii_case("esc"),
            _ => false,
        };
        if !is_input {
            return Ok(());
        }
        let fg = self.p.foreground_window()?;
        if self.observed.as_ref().is_some_and(|o| o.handle == fg.handle) || !fg.title.trim().is_empty() {
            return Ok(());
        }
        if self.p.readable_count(&fg).map(|n| n == 0).unwrap_or(false) {
            self.trace.ev("blind_input_refused", json!({ "process": fg.process }));
            bail!("an unreadable popup has focus; keys would pick invisible items. Refused (press esc first)");
        }
        Ok(())
    }

    /// Run a whole program (file mode). Returns the final line, if any.
    pub fn run_lines(&mut self, lines: impl IntoIterator<Item = String>) -> Result<Option<Final>> {
        for l in lines {
            for item in parse_line(&l) {
                match item? {
                    Line::Step(s) => self.exec_step(&s)?,
                    Line::Final(f) => return Ok(Some(f)),
                    Line::Narration(_) | Line::Plan(_) | Line::At(_) | Line::Remember(_) => {}
                }
            }
        }
        Ok(None)
    }

    /// Plan -> act -> replan until done, ask, fail, kill, or a budget runs out (review C8: 6 calls, 60 s).
    /// Treat the next steps as planner output for this user intent (provenance and taint rules
    /// apply). Without it, a program file counts as written by the user.
    pub fn set_intent(&mut self, intent: &str) {
        self.intent_lc = intent.to_lowercase();
    }

    /// Route R1: run a reflex intent with no model call. `t_submit` is when the intent was submitted
    /// (process start for the CLI), for time-to-first-action.
    /// Move what the user said during the run into `steer_notes`; true if there is any.
    fn pull_steer(&mut self) -> bool {
        if let Some(f) = &self.opts.steer {
            self.steer_notes.extend(f());
        }
        !self.steer_notes.is_empty()
    }

    /// Every tab of the open browser windows (of one browser when named), read from each window's
    /// tab strip. A window whose tabs cannot be read still counts as its front tab.
    pub fn browser_tabs(&mut self, browser: Option<&str>) -> Result<Vec<TabInfo>> {
        let me = std::process::id();
        // BJ_BROWSER_PIDS (tests): only these browser processes, never the user's own browser.
        let only: Option<Vec<u32>> = std::env::var("BJ_BROWSER_PIDS").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect());
        let wins: Vec<WindowInfo> = self.p.windows()?.into_iter()
            .filter(|w| w.pid != me && is_browser(&w.process) && browser.is_none_or(|b| browser_matches(b, &w.process)))
            .filter(|w| only.as_ref().is_none_or(|o| o.contains(&w.pid)))
            .collect();
        let mut out = vec![];
        for w in wins {
            let mut got = false;
            if let Ok(snap) = self.p.snapshot(&w) {
                for n in &snap.nodes {
                    if bj_platform::neutral_role(&n.role) == "tabitem" && !n.name.trim().is_empty() {
                        out.push(TabInfo { window: w.clone(), title: n.name.clone() });
                        got = true;
                    }
                }
            }
            if !got {
                out.push(TabInfo { window: w.clone(), title: page_title(&w.title) });
            }
        }
        Ok(out)
    }

    /// Bring the tab's window forward and select the tab.
    pub fn switch_tab(&mut self, t: &TabInfo) -> Result<String> {
        self.p.activate(&t.window)?;
        self.allowed_pids.insert(t.window.pid);
        if page_title(&t.window.title) == page_title(&t.title) {
            return Ok(format!("switched to “{}”", t.title));
        }
        let snap = self.p.snapshot(&t.window)?;
        let i = snap.nodes.iter().position(|n| bj_platform::neutral_role(&n.role) == "tabitem" && n.name == t.title)
            .ok_or_else(|| anyhow!("the “{}” tab went away", t.title))?;
        let el = self.p.resolve(&Selector::Index(i), Duration::from_millis(300))?;
        self.p.perform(el, &Action::Press)?;
        self.trace.ev("switch_tab", json!({ "tab": t.title }));
        Ok(format!("switched to the “{}” tab", short(&t.title, 50)))
    }

    /// Open windows of the app whose name sounds like `name` (topmost first): matched against the
    /// process name ("chrome"), the app part of the title ("Google Chrome") and the whole title.
    fn windows_like(&mut self, name: &str) -> Result<Vec<WindowInfo>> {
        use bj_platform::names::{score, SURE};
        let wins = self.p.windows()?;
        let me = std::process::id();
        // The app a window belongs to, as the name that matched: its process, or the app part of
        // its title. Several apps can share one process (web apps in Chrome, Store apps), so the
        // windows to close are the ones with the same matching key, not the same process.
        let stem = |w: &WindowInfo| w.process.to_lowercase().trim_end_matches(".exe").to_string();
        let tail = |w: &WindowInfo| w.title.rsplit(" - ").next().unwrap_or("").to_lowercase();
        let fit = |w: &WindowInfo| -> (f32, bool) {
            let (sp, st) = (score(name, &stem(w)), score(name, &tail(w)).max(score(name, &w.title)));
            if st >= sp { (st, true) } else { (sp, false) }
        };
        let best = wins.iter().filter(|w| w.pid != me).map(|w| (fit(w), w)).fold(None, |acc: Option<((f32, bool), &WindowInfo)>, x| match acc {
            Some(a) if a.0 .0 >= x.0 .0 => Some(a),
            _ => Some(x),
        });
        Ok(match best {
            Some(((sc, by_title), b)) if sc >= SURE => {
                let key = if by_title { tail(b) } else { stem(b) };
                wins.iter().filter(|w| w.pid != me && (if by_title { tail(w) } else { stem(w) }) == key).cloned().collect()
            }
            _ => vec![],
        })
    }

    pub fn run_reflex(&mut self, r: &reflex::Reflex, intent: &str, target: Option<WindowInfo>, t_submit: Instant) -> Result<Outcome> {
        use reflex::Reflex;
        self.route = "simple";
        self.trace.ev("intent", json!({ "intent": intent, "route": "R1", "reflex": format!("{r:?}") }));
        self.audit.write(json!({ "ev": "run_start", "intent": intent, "route": "R1" }));
        let first = |me: &mut Self| {
            let ms = t_submit.elapsed().as_secs_f64() * 1000.0;
            me.trace.ev("first_action", json!({ "since_submit_ms": ms }));
        };
        if matches!(r, Reflex::VolumeSet(_) | Reflex::VolumeStep { .. } | Reflex::Mute(_)) {
            if let Ok((level, muted)) = self.p.volume() {
                self.backs.push(undo::Back::Volume { level, muted });
            }
        }
        let res: Result<String> = (|| -> Result<String> {
            match r {
                Reflex::Open(app) => {
                    first(self);
                    match self.p.launch(app) {
                        Ok(new) => {
                            if new {
                                if let Ok(w) = self.p.foreground_window() {
                                    self.backs.push(undo::Back::CloseWindow { window: w });
                                }
                            }
                            Ok(format!("opened {app}"))
                        }
                        // The app index named it but it would not start: the website, else the planner.
                        Err(e) if format!("{e:#}").contains("no installed app") => match reflex::site(app) {
                            Some(url) => {
                                self.open_url_smart(url, None, target.clone())?;
                                Ok(format!("opened {url}"))
                            }
                            None => bail!("{NEED_AI}no app or website called “{app}”"),
                        },
                        Err(e) => Err(e),
                    }
                }
                Reflex::SwitchTo(app) => {
                    first(self);
                    match self.p.switch_to(app)? {
                        Some(w) => Ok(format!("switched to \"{}\"", w.title)),
                        None => {
                            // An open browser tab by that name ("go to zoho mail") before launching anything.
                            let tabs = self.browser_tabs(None)?;
                            if let Some(t) = pick_tab(app, &tabs, 0.88) {
                                return self.switch_tab(&tabs[t]);
                            }
                            // Heard a little wrong ("switch to orbit layer"): the open app whose name
                            // sounds like it, before starting another copy of it.
                            if let Some(w) = self.windows_like(app)?.into_iter().next() {
                                self.p.activate(&w)?;
                                return Ok(format!("switched to \"{}\"", w.title));
                            }
                            match route_open(self.p, app) {
                                OpenRoute::Url(url) => {
                                    self.open_url_smart(&url, None, target.clone())?;
                                    Ok(format!("opened {url}"))
                                }
                                OpenRoute::Suggest(s) => bail!("no app or website called “{app}” (did you mean “{s}”?)"),
                                OpenRoute::App => {
                                    self.p.launch(app)?;
                                    Ok(format!("{app} was not open; launched it"))
                                }
                                OpenRoute::Unknown => bail!("{NEED_AI}no app, open tab or website called “{app}”"),
                            }
                        }
                    }
                }
                Reflex::OpenUrl { url, browser } => {
                    first(self);
                    self.open_url_smart(url, browser.as_deref(), target.clone())?;
                    Ok(format!("opened {url}{}", browser.as_deref().map(|b| format!(" in {b}")).unwrap_or_default()))
                }
                Reflex::Settings { page, uri } => {
                    first(self);
                    self.p.launch(uri)?;
                    Ok(format!("opened {page} settings"))
                }
                Reflex::VolumeSet(n) => {
                    first(self);
                    self.p.set_volume(Some(*n as f32 / 100.0), Some(false))?;
                    let (v, _) = self.p.volume()?;
                    Ok(format!("volume is {:.0}%", v * 100.0))
                }
                Reflex::VolumeStep { up, points } => {
                    let (v, _) = self.p.volume()?;
                    let d = *points as f32 / 100.0;
                    first(self);
                    self.p.set_volume(Some(if *up { v + d } else { v - d }), if *up { Some(false) } else { None })?;
                    let (v2, _) = self.p.volume()?;
                    Ok(format!("volume {:.0}% -> {:.0}%", v * 100.0, v2 * 100.0))
                }
                Reflex::Mute(m) => {
                    first(self);
                    self.p.set_volume(None, Some(*m))?;
                    let (_, muted) = self.p.volume()?;
                    if muted != *m {
                        bail!("mute state did not change");
                    }
                    Ok(if *m { "muted".into() } else { "unmuted".into() })
                }
                Reflex::Media(key) => {
                    first(self);
                    self.p.inject_keys(key)?;
                    Ok(format!("sent {key}"))
                }
                Reflex::Close { app, all } => {
                    let wins = match app {
                        // The window in front: the topmost app window (never bungeejump's own or
                        // the taskbar; the GUI passes the window that was in front before it).
                        None => vec![match target.clone() {
                            Some(w) => w,
                            None => self.p.target_window()?,
                        }],
                        Some(a) => {
                            let mut v = self.p.app_windows(a)?;
                            if v.is_empty() {
                                // Heard a little wrong ("close crome", "close cloud"): the open app
                                // whose name sounds like it.
                                v = self.windows_like(a)?;
                            }
                            if v.is_empty() {
                                use bj_platform::names::{best, SURE};
                                let apps = self.p.apps();
                                if best(a, apps.iter().map(|x| x.name.as_str())).is_some_and(|(_, sc)| sc >= SURE) {
                                    bail!("{a} isn't open");
                                }
                                bail!("{NEED_AI}no {a} window is open");
                            }
                            // Windows come topmost first: "close Chrome" closes the Chrome window on top.
                            if *all { v } else { v.into_iter().take(1).collect() }
                        }
                    };
                    first(self);
                    for w in &wins {
                        self.progress(&format!("close “{}”", short(&w.title, 40)));
                        self.p.close_window(w)?;
                        self.backs.push(undo::Back::Reopen { process: w.process.clone(), title: w.title.clone() });
                    }
                    Ok(format!("closed {}", wins.iter().map(|w| format!("\"{}\"", w.title)).collect::<Vec<_>>().join(", ")))
                }
                Reflex::CloseAll { keep_top } => {
                    let top = match target.clone() {
                        Some(w) => Some(w),
                        None => self.p.target_window().ok(),
                    };
                    let me = std::process::id();
                    let mut wins: Vec<WindowInfo> = self.p.windows()?.into_iter().filter(|w| w.pid != me && !w.title.is_empty()).collect();
                    if *keep_top {
                        let keep = top.as_ref().map(|t| t.handle).unwrap_or(0);
                        wins.retain(|w| w.handle != keep);
                    }
                    if wins.is_empty() {
                        return Ok(if *keep_top { "no other window is open".into() } else { "no window is open".into() });
                    }
                    let mut names: Vec<String> = wins.iter().map(|w| short(&w.title, 30)).take(5).collect();
                    if wins.len() > 5 {
                        names.push(format!("{} more", wins.len() - 5));
                    }
                    let what = format!("close {} window{} ({})", wins.len(), if wins.len() == 1 { "" } else { "s" }, names.join(", "));
                    if !self.ask_user(&what) {
                        bail!("user declined: {what}");
                    }
                    first(self);
                    let mut closed = 0;
                    let mut failed = vec![];
                    for w in &wins {
                        self.progress(&format!("close “{}”", short(&w.title, 40)));
                        match self.p.close_window(w) {
                            Ok(()) => closed += 1,
                            Err(e) => failed.push(format!("{}: {e:#}", short(&w.title, 30))),
                        }
                    }
                    self.trace.ev("close_all", json!({ "closed": closed, "failed": failed }));
                    Ok(format!("closed {closed} of {} windows{}", wins.len(), if failed.is_empty() { String::new() } else { format!(" (not: {})", failed.join("; ")) }))
                }
                Reflex::NewTab => {
                    let w = match target.clone().filter(|w| is_browser(&w.process)) {
                        Some(w) => w,
                        None => self.p.windows()?.into_iter().find(|w| is_browser(&w.process)).ok_or_else(|| anyhow!("no browser window is open"))?,
                    };
                    self.p.activate(&w)?;
                    first(self);
                    self.p.inject_keys("ctrl+t")?;
                    self.backs.push(undo::Back::CloseTab { window: w.clone() });
                    Ok(format!("new tab in \"{}\"", w.title))
                }
                Reflex::Tab { what, browser } => {
                    let tabs = self.browser_tabs(browser.as_deref())?;
                    let mut top: Vec<(f32, String)> = tabs.iter().map(|t| (tab_score(what, &t.title), short(&t.title, 40))).collect();
                    top.sort_by(|a, b| b.0.total_cmp(&a.0));
                    top.truncate(3);
                    self.trace.ev("tabs", json!({ "n": tabs.len(), "top": top }));
                    if let Some(t) = pick_tab(what, &tabs, 0.6) {
                        first(self);
                        return self.switch_tab(&tabs[t]);
                    }
                    if let Some(url) = reflex::site(what).map(String::from).or_else(|| {
                        use bj_platform::names::{best, SURE};
                        best(what, reflex::SITES.iter().map(|(k, _)| *k)).filter(|(_, sc)| *sc >= SURE).and_then(|(k, _)| reflex::site(k).map(String::from))
                    }) {
                        first(self);
                        self.open_url_smart(&url, browser.as_deref(), target.clone())?;
                        return Ok(format!("no “{what}” tab was open; opened {url}"));
                    }
                    // Unsure: name the likeliest tabs (speech-to-text often mangles brand names).
                    let near: Vec<String> = top.iter().filter(|(sc, _)| *sc >= 0.55).map(|(_, t)| format!("“{t}”")).collect();
                    if !near.is_empty() {
                        bail!("{ASK}Which tab did you mean: {}?", near.join(", "));
                    }
                    bail!("{NEED_AI}no open tab called “{what}”")
                }
                Reflex::SearchHere(q) => {
                    let w = match target.clone() {
                        Some(w) => w,
                        None => self.p.target_window()?,
                    };
                    if !is_browser(&w.process) {
                        bail!("{NEED_AI}no web page is in front to search");
                    }
                    let page = page_title(&w.title);
                    let site = ["youtube", "amazon", "flipkart", "wikipedia", "github"].into_iter()
                        .find(|s| page.ends_with(s) || page.contains(&format!("- {s}")) || page == *s);
                    let url = reflex::search_url_for(site.unwrap_or("google"), q).ok_or_else(|| anyhow!("no search for that site"))?;
                    first(self);
                    self.open_url_smart(&url, None, Some(w))?;
                    Ok(format!("searched {} for “{q}”", site.unwrap_or("google")))
                }
                Reflex::Nav { key, times } => {
                    let w = match target.clone() {
                        Some(w) => w,
                        None => self.p.target_window()?,
                    };
                    self.p.activate(&w)?;
                    first(self);
                    for k in 0..*times {
                        if k > 0 {
                            // Let the page start loading, or the browser merges the presses.
                            std::thread::sleep(Duration::from_millis(350));
                        }
                        self.p.inject_keys(key)?;
                    }
                    let opposite = match *key {
                        "alt+left" => Some("alt+right"),
                        "alt+right" => Some("alt+left"),
                        "ctrl+plus" => Some("ctrl+minus"),
                        "ctrl+minus" => Some("ctrl+plus"),
                        "ctrl+shift+t" => Some("ctrl+w"),
                        _ => None,
                    };
                    if let Some(k) = opposite {
                        self.backs.push(undo::Back::Keys { window: w.clone(), keys: k.into(), times: *times });
                    }
                    let what = match *key {
                        "alt+left" => "back",
                        "alt+right" => "forward",
                        "f5" => "reloaded",
                        k => k,
                    };
                    Ok(format!("{what}{} in \"{}\"", if *times > 1 { format!(" ×{times}") } else { String::new() }, w.title))
                }
                Reflex::CloseTab => {
                    let w = match target.clone() {
                        Some(w) => w,
                        None => self.p.target_window()?,
                    };
                    self.p.activate(&w)?;
                    first(self);
                    self.p.inject_keys("ctrl+w")?;
                    if is_browser(&w.process) {
                        self.backs.push(undo::Back::ReopenTab { window: w.clone() });
                    }
                    Ok(format!("closed a tab in \"{}\"", w.title))
                }
                Reflex::Place { app, place } => {
                    let w = match app {
                        Some(a) => match self.p.app_windows(a)?.into_iter().next() {
                            Some(w) => w,
                            None => {
                                // "put the paint canvas to fullscreen", "make the dimension full screen":
                                // the window in front, when the words point at it rather than at another app.
                                let front = match target.clone() {
                                    Some(w) => w,
                                    None => self.p.target_window()?,
                                };
                                let hay = format!("{} {}", front.title, front.process).to_lowercase();
                                let parts = ["canvas", "dimension", "dimensions", "window", "screen", "page", "document", "file", "image", "picture", "drawing", "app"];
                                let points_here = a.split_whitespace().any(|w| (w.len() >= 3 && hay.contains(w)) || parts.contains(&w));
                                if !points_here {
                                    bail!("{NEED_AI}no {a} window is open");
                                }
                                front
                            }
                        },
                        None => match target.clone() {
                            Some(w) => w,
                            None => self.p.target_window()?,
                        },
                    };
                    first(self);
                    self.progress(&format!("move “{}” to the {}", short(&w.title, 40), place.replace('-', " ")));
                    self.p.place_window(&w, place)?;
                    Ok(format!("moved \"{}\" to {place}", w.title))
                }
                Reflex::Remember(what) => {
                    let fact = knowledge::as_fact(what);
                    if !self.knowledge.add_fact(&fact) {
                        bail!("I won't keep that: it looks like a password or code");
                    }
                    self.emit(RunEvent::Learned(fact.clone()));
                    Ok(format!("remembered: {fact}"))
                }
                Reflex::Forget(what) => {
                    let n = self.knowledge.forget(what);
                    if n == 0 {
                        bail!("I didn't know anything about “{what}”");
                    }
                    self.emit(RunEvent::Say(format!("Forgot {n} thing{} about “{what}”.", if n == 1 { "" } else { "s" })));
                    Ok(format!("forgot {n}"))
                }
                Reflex::Recall => {
                    let f: Vec<String> = self.knowledge.facts().map(|e| e.text.clone()).collect();
                    let msg = if f.is_empty() {
                        "I don't know anything about you yet. Say “remember my brand is …” to teach me.".to_string()
                    } else {
                        format!("I know {} thing{}: {}", f.len(), if f.len() == 1 { "" } else { "s" }, f.join(". "))
                    };
                    self.emit(RunEvent::Say(msg.clone()));
                    Ok(msg)
                }
                // Handled before reflexes run (see `Executor::history`).
                Reflex::History(_) => bail!("{NEED_AI}undo history is handled by run_command"),
                Reflex::Window(state) => {
                    let w = match target.clone() {
                        Some(w) => w,
                        None => self.p.target_window()?,
                    };
                    first(self);
                    self.p.set_window_state(&w, state)?;
                    if *state != "restore" {
                        self.backs.push(undo::Back::Restore { window: w.clone() });
                    }
                    Ok(format!("{state} \"{}\"", w.title))
                }
            }
        })();
        let out = match res {
            Ok(msg) => {
                self.say(&format!("[reflex] {msg}"));
                self.trace.ev("done", json!({ "calls": 0, "route": "R1", "result": msg, "elapsed_ms": t_submit.elapsed().as_secs_f64() * 1000.0 }));
                Outcome::Done
            }
            Err(e) if format!("{e:#}").contains("KILLED") => Outcome::Killed,
            Err(e) => {
                let m = format!("{e:#}");
                match m.find(ASK) {
                    Some(i) => Outcome::Asked(m[i + ASK.len()..].to_string()),
                    None => Outcome::Failed(m),
                }
            }
        };
        self.audit.write(json!({ "ev": "run_end", "outcome": format!("{out:?}") }));
        Ok(out)
    }

    /// "undo", "open it again", "redo", "do it again" (see [`undo`]).
    fn history(&mut self, h: reflex::Hist, intent: &str, t_submit: Instant, planner: Option<Arc<dyn Planner>>, target: Option<WindowInfo>) -> Result<(Outcome, &'static str)> {
        use reflex::Hist;
        self.route = "simple";
        self.trace.ev("intent", json!({ "intent": intent, "route": "history", "what": format!("{h:?}") }));
        let front_keys = |me: &mut Self, keys: &str| -> Result<(Outcome, &'static str)> {
            let w = match target.clone() {
                Some(w) => w,
                None => me.p.target_window()?,
            };
            me.p.activate(&w)?;
            me.p.inject_keys(keys)?;
            me.progress(&format!("press {keys} in “{}”", short(&w.title, 40)));
            Ok((Outcome::Done, "simple"))
        };
        match h {
            Hist::Undo(times) => {
                let mut undid = 0;
                for _ in 0..times {
                    let Some(e) = undo::take_last() else { break };
                    self.trace.ev("undo", json!({ "intent": e.intent, "backs": format!("{:?}", e.backs), "route": e.route }));
                    if e.backs.is_empty() {
                        // Not tracked here (typing, clicks): the planner reverses its own steps.
                        let Some(pl) = planner.clone() else {
                            return Ok((Outcome::Failed(format!("I can't undo “{}” without the AI planner", e.intent)), "simple"));
                        };
                        let did = if e.did.is_empty() { "nothing recorded".to_string() } else { e.did.join("; ") };
                        let ask = format!(
                            "Undo the earlier request “{}” (what was done: {did}). Put things back as they were before it: \
                             press the app's undo (ctrl+z) once for each change it made, or reverse the steps. Do not redo the request.",
                            e.intent
                        );
                        let out = self.run_intent(pl, &ask, target.clone())?;
                        if !matches!(out, Outcome::Done) {
                            return Ok((out, self.route));
                        }
                    } else {
                        for b in e.backs.iter().rev() {
                            let m = self.apply_back(b)?;
                            self.progress(&format!("undo “{}”: {m}", short(&e.intent, 40)));
                        }
                    }
                    undid += 1;
                }
                if undid == 0 {
                    // Nothing of ours to undo just now: the app's own undo.
                    return front_keys(self, "ctrl+z");
                }
                Ok((Outcome::Done, self.route))
            }
            Hist::Reopen => match undo::take_reopen() {
                Some(e) => {
                    self.trace.ev("reopen", json!({ "intent": e.intent, "backs": format!("{:?}", e.backs) }));
                    for b in e.backs.iter().rev() {
                        let m = self.apply_back(b)?;
                        self.progress(&m);
                    }
                    Ok((Outcome::Done, "simple"))
                }
                None => match planner {
                    // Nothing closed this session: the planner reads the running memory.
                    Some(pl) => {
                        let out = self.run_intent(pl, intent, target)?;
                        Ok((out, self.route))
                    }
                    None => Ok((Outcome::Failed("I haven't closed anything to open again".into()), "simple")),
                },
            },
            Hist::Redo => match undo::take_redo() {
                Some(i) => {
                    self.trace.ev("redo", json!({ "intent": i }));
                    self.progress(&format!("redo “{i}”"));
                    self.replayed = Some(i.clone());
                    run_command_in(self, &i, t_submit, planner, target)
                }
                None => front_keys(self, "ctrl+y"),
            },
            Hist::Again => match undo::last_intent() {
                Some(i) => {
                    self.trace.ev("again", json!({ "intent": i }));
                    self.progress(&format!("again: “{i}”"));
                    self.replayed = Some(i.clone());
                    run_command_in(self, &i, t_submit, planner, target)
                }
                None => Ok((Outcome::Failed("there is nothing to do again yet".into()), "simple")),
            },
        }
    }

    /// Put back one change (see [`undo::Back`]); says what it did.
    fn apply_back(&mut self, b: &undo::Back) -> Result<String> {
        use undo::Back;
        self.check_kill()?;
        // The window, if it is still open (the handle may have gone: then another window of the app).
        let alive = |me: &mut Self, w: &WindowInfo| -> Option<WindowInfo> {
            let wins = me.p.windows().ok()?;
            wins.iter().find(|x| x.handle == w.handle).cloned().or_else(|| wins.into_iter().find(|x| x.process.eq_ignore_ascii_case(&w.process)))
        };
        let launch = |me: &mut Self, what: &str| -> Result<()> {
            if std::env::var_os("BJ_TEST_NO_LAUNCH").is_some() {
                me.trace.ev("launch_skipped", json!({ "app": what }));
                return Ok(());
            }
            me.p.launch(what).map(|_| ())
        };
        match b {
            Back::Reopen { process, title } => {
                if is_browser(process) {
                    // The browser's own "reopen closed window": in a window of it that is still
                    // open, else after starting it.
                    let w = self.p.windows()?.into_iter().find(|x| x.process.eq_ignore_ascii_case(process));
                    match w {
                        Some(w) => self.p.activate(&w)?,
                        None => {
                            launch(self, process.trim_end_matches(".exe"))?;
                            std::thread::sleep(Duration::from_millis(600));
                        }
                    }
                    self.p.inject_keys("ctrl+shift+t")?;
                    return Ok(format!("reopened “{}”", short(title, 40)));
                }
                // Store apps run inside ApplicationFrameHost: open them by their title.
                let app = if process.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
                    title.rsplit(" - ").next().unwrap_or(title).trim().to_string()
                } else {
                    process.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
                };
                launch(self, &app)?;
                Ok(format!("opened {app} again (was “{}”)", short(title, 40)))
            }
            Back::ReopenTab { window } => {
                let w = alive(self, window).ok_or_else(|| anyhow!("the browser window is closed"))?;
                self.p.activate(&w)?;
                self.p.inject_keys("ctrl+shift+t")?;
                Ok(format!("reopened the tab in “{}”", short(&w.title, 40)))
            }
            Back::CloseTab { window } => {
                let w = alive(self, window).ok_or_else(|| anyhow!("the browser window is closed"))?;
                self.p.activate(&w)?;
                self.p.inject_keys("ctrl+w")?;
                Ok(format!("closed the tab in “{}”", short(&w.title, 40)))
            }
            Back::Keys { window, keys, times } => {
                let w = alive(self, window).ok_or_else(|| anyhow!("that window is closed"))?;
                self.p.activate(&w)?;
                for k in 0..*times {
                    if k > 0 {
                        std::thread::sleep(Duration::from_millis(350));
                    }
                    self.p.inject_keys(keys)?;
                }
                Ok(format!("pressed {keys} in “{}”", short(&w.title, 40)))
            }
            Back::Restore { window } => {
                let w = alive(self, window).filter(|w| w.handle == window.handle).ok_or_else(|| anyhow!("that window is closed"))?;
                self.p.set_window_state(&w, "restore")?;
                let _ = self.p.activate(&w);
                Ok(format!("restored “{}”", short(&w.title, 40)))
            }
            Back::CloseWindow { window } => {
                let open = self.p.windows()?.into_iter().find(|x| x.handle == window.handle);
                match open {
                    Some(w) => {
                        self.p.close_window(&w)?;
                        Ok(format!("closed “{}”", short(&w.title, 40)))
                    }
                    None => Ok("it was already closed".into()),
                }
            }
            Back::Volume { level, muted } => {
                self.p.set_volume(Some(*level), Some(*muted))?;
                Ok(format!("volume back to {:.0}%{}", level * 100.0, if *muted { " (muted)" } else { "" }))
            }
        }
    }

    /// Count down on the screen, take a webcam photo on "Shoot!", pick a hand, and let the
    /// planner say what the user played and who won.
    pub fn rock_paper_scissors(&mut self, planner: Arc<dyn Planner>, start: Option<WindowInfo>) -> Result<Outcome> {
        use bj_platform::overlay::note;
        self.trace.ev("game", json!({ "game": "rock paper scissors" }));
        for w in ["Rock…", "Paper…", "Scissors…"] {
            note(w, 1500);
            std::thread::sleep(Duration::from_millis(700));
            if self.p.kill_requested() {
                return Ok(Outcome::Killed);
            }
        }
        note("Shoot! Hold it there…", 2500);
        let photo = match bj_platform::camera::photo(960) {
            Ok((png, w, h)) => {
                use base64::Engine;
                self.trace.ev("camera", json!({ "w": w, "h": h, "bytes": png.len() }));
                base64::engine::general_purpose::STANDARD.encode(&png)
            }
            Err(e) => return Ok(Outcome::Failed(format!("I couldn't use the camera: {e:#}"))),
        };
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let mine = ["rock", "paper", "scissors"][(nanos % 3) as usize];
        self.camera_pre = Some(photo);
        let intent = format!(
            "Rock, paper, scissors. I (bungeejump) played {mine}. From the CAMERA photo, what does the user's hand show: rock (a fist), \
             paper (an open flat hand) or scissors (two fingers out)? Answer in one short line, talking to the user: what they played, \
             what I played, and who won (rock beats scissors, scissors beats paper, paper beats rock; the same hand is a draw). \
             If no hand is clear in the photo, say so and ask them to try again."
        );
        self.run_intent(planner, &intent, start)
    }

    pub fn run_intent(&mut self, planner: Arc<dyn Planner>, intent: &str, start: Option<WindowInfo>) -> Result<Outcome> {
        self.audit.write(json!({ "ev": "run_start", "intent": intent, "trace": self.trace.path.as_ref().map(|p| p.display().to_string()) }));
        let r = self.run_intent_inner(planner, intent, start);
        self.audit.write(json!({ "ev": "run_end", "outcome": match &r { Ok(o) => format!("{o:?}"), Err(e) => format!("error: {e:#}") } }));
        r
    }

    fn run_intent_inner(&mut self, planner: Arc<dyn Planner>, intent: &str, start: Option<WindowInfo>) -> Result<Outcome> {
        self.intent_lc = intent.to_lowercase();
        let one_step = std::env::var("BJ_ONE_STEP").as_deref() == Ok("1");
        let started = Instant::now();
        self.trace.ev("intent", json!({ "intent": intent }));
        let target = match start {
            Some(w) => w,
            None => self.p.target_window()?,
        };
        self.p.activate(&target)?;
        let mut progress: Vec<String> = vec![];
        let mut think = false;
        let mut noop_rounds = 0u32;
        let mut lookups = 0u32;
        self.confirmed_any = false;
        let app = target.process.clone();
        // Exact-match program cache: replay what worked for this very intent, verified step by step.
        // Replay a remembered program only where it is safe to: not in design apps, not for a
        // request that points at something on the screen.
        let replay_ok = !is_canvas(&target) && !points_at_something(intent);
        if let Some(rec) = self.memory.exact(&app, intent).cloned().filter(|_| replay_ok) {
            self.observe(&target)?;
            self.trace.ev("cache_replay", json!({ "steps": rec["steps"].as_array().map(|a| a.len()) }));
            self.say("[memory] replaying the program that worked for this intent before");
            let mut ok = true;
            for (k, st) in rec["steps"].as_array().cloned().unwrap_or_default().iter().enumerate() {
                let mut parsed = parse_line(&st.to_string());
                let step = match parsed.pop() {
                    Some(Ok(Line::Step(s))) => s,
                    _ => {
                        ok = false;
                        break;
                    }
                };
                match self.exec_step(&step) {
                    Ok(()) => progress.push(format!("done (remembered): {}", step.raw)),
                    Err(e) if format!("{e:#}").contains("KILLED") => return Ok(Outcome::Killed),
                    Err(e) => {
                        progress.push(format!("a remembered program for this intent failed at step {}: {} -> {e:#}. Continue from the SCREEN.", k + 1, step.raw));
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                let check = match parse_line(&rec["done"].to_string()).pop() {
                    Some(Ok(Line::Final(Final::Done(c)))) => c,
                    _ => None,
                };
                let verified = match &check {
                    Some(c) => self.wait_expect(c, Duration::from_secs(2)).is_ok(),
                    None => true,
                };
                if verified {
                    self.route = "memory";
                    self.trace.ev("done", json!({ "calls": 0, "cache_hit": true, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0 }));
                    return Ok(Outcome::Done);
                }
                progress.push("a remembered program ran but its result check failed. Continue from the SCREEN.".into());
            }
            self.trace.ev("cache_miss_after_replay", json!({}));
            self.memory.forget_exact(&app, intent);
        }
        // R1 exact-match rule: "click X" where X names exactly one pressable element. No model call.
        if progress.is_empty() {
            if let Some(name) = press_target(intent) {
                self.observe(&target)?;
                let want = norm_label(&name);
                let hits: Vec<usize> = self.id_info.iter().enumerate()
                    .filter(|(_, (role, n, _))| PRESSABLE.contains(&role.as_str()) && norm_label(n) == want)
                    .map(|(k, _)| k)
                    .collect();
                self.trace.ev("exact_match", json!({ "name": name, "hits": hits.len() }));
                if hits.len() == 1 {
                    let raw = json!({ "do": "press", "target": format!("e{}", hits[0] + 1) }).to_string();
                    if let Some(Ok(Line::Step(step))) = parse_line(&raw).pop() {
                        self.say(&format!("[reflex] exact match: press \"{name}\""));
                        match self.exec_step(&step) {
                            Ok(()) => {
                                self.route = "exact";
                                self.trace.ev("done", json!({ "calls": 0, "route": "R1-exact", "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0 }));
                                return Ok(Outcome::Done);
                            }
                            Err(e) if format!("{e:#}").contains("KILLED") => return Ok(Outcome::Killed),
                            Err(e) if format!("{e:#}").contains("declined") => return Ok(Outcome::Failed(format!("{e:#}"))),
                            Err(e) => progress.push(format!("FAILED: {raw} -> {e:#}")),
                        }
                    }
                }
            }
        }
        let mut run_steps: Vec<(u32, Value)> = vec![];
        let mut failed_calls: std::collections::HashSet<u32> = Default::default();
        // Canvas work (drawing, design tools) needs look-act-check rounds: allow a few more.
        let mut budget = self.opts.max_calls;
        let mut time_limit = self.opts.max_time;
        let mut verify_forced = false;
        let mut click_checked = false;
        let mut stages_checked = false;
        let mut round_sigs: Vec<String> = vec![];
        let mut repeats = 0u32;
        self.pointer_unchecked = false;
        let mut call = 0u32;
        while call < budget {
            call += 1;
            let call = call - 1;
            if started.elapsed() > time_limit {
                return Ok(Outcome::Failed("time budget exhausted".into()));
            }
            if self.p.kill_requested() {
                self.trace.ev("killed", json!({ "where": "round" }));
                return Ok(Outcome::Killed);
            }
            // A spoken request already acted on: the AI read its unsure words as what it pressed.
            // Without this it may look for the misheard words again and ask ("no 'drops' here").
            if call > 0 && !self.did.is_empty() {
                if let Some(u) = spoken_words(intent).filter(|u| !u.is_empty()) {
                    let note = format!(
                        "SPOKEN REQUEST ALREADY ACTED ON: you read the unsure words {} as what you did ({}). Those heard words are \
                         sound-alikes and will not appear on the SCREEN: judge the result by your reading. If it is done, reply {{\"done\":{{}}}}.",
                        u.iter().map(|w| format!("“{w}”")).collect::<Vec<_>>().join(", "),
                        short(&self.did.join("; "), 160)
                    );
                    if !progress.iter().any(|p| p.starts_with("SPOKEN REQUEST ALREADY ACTED ON")) {
                        progress.push(note);
                    }
                }
            }
            // What the user said while we worked steers this round (Skydive-style "no, up, up").
            self.pull_steer();
            if !self.steer_notes.is_empty() {
                let said = std::mem::take(&mut self.steer_notes).join(" / ");
                self.trace.ev("steer", json!({ "said": said }));
                self.emit(RunEvent::Status(format!("Got it: “{said}”")));
                progress.push(format!(
                    "THE USER JUST SAID, while you were working: “{said}”. It corrects or adds to the INTENT and overrides your plan: \
                     look at the SCREEN and do what they mean now (undo with ctrl+z if they reject what you did)."
                ));
                think = true;
                budget = budget.max(call + 3);
            }
            // The window to observe: the foreground one, unless it is a terminal or the agent's own host.
            let (win, screen) = self.observe_for_planner(&target, &mut progress)?;
            let memory = self.memory.hints(&win.process, intent);
            if !memory.is_empty() {
                self.trace.ev("memory_hints", json!({ "n": memory.len() }));
            }
            // Vision fallback: attach a screenshot when the accessibility tree is too thin to act on
            // (games, canvases, remote desktops), or on a retry after a failed round.
            let vision = std::env::var("BJ_VISION").unwrap_or_default();
            let canvas = is_canvas(&win);
            self.saw_canvas |= canvas;
            if canvas {
                budget = budget.max(self.opts.max_calls + 4);
            }
            // The webcam: asked for by the planner, or the request is about what the camera sees.
            if call == 0 && wants_camera(intent) {
                self.want_camera = true;
            }
            let camera = if let Some(c) = self.camera_pre.take() {
                self.want_camera = false;
                Some(c)
            } else if std::mem::take(&mut self.want_camera) && planner.vision() {
                self.emit(RunEvent::Status("Looking through the camera…".into()));
                match bj_platform::camera::photo(960) {
                    Ok((png, w, h)) => {
                        use base64::Engine;
                        self.trace.ev("camera", json!({ "w": w, "h": h, "bytes": png.len() }));
                        Some(base64::engine::general_purpose::STANDARD.encode(&png))
                    }
                    Err(e) => {
                        self.trace.ev("camera_failed", json!({ "err": format!("{e:#}") }));
                        progress.push(format!("CAMERA: no photo: {e:#}. Tell the user with {{\"answer\":...}} in plain words."));
                        None
                    }
                }
            } else {
                None
            };
            let want_shot = planner.vision()
                && vision != "never"
                && (vision == "always" || (self.id_info.len() < 4 && camera.is_none()) || canvas || self.want_look || (think && vision != "thin"));
            self.want_look = false;
            if want_shot {
                self.pointer_unchecked = false;
            }
            self.shot = None;
            let image = if want_shot {
                match self.p.capture(&win, 1280) {
                    Ok(sh) => {
                        use base64::Engine;
                        self.trace.ev("screenshot", json!({ "w": sh.width, "h": sh.height, "bytes": sh.png.len(), "elements": self.id_info.len() }));
                        self.shot = Some((sh.rect, sh.scale));
                        Some(base64::engine::general_purpose::STANDARD.encode(&sh.png))
                    }
                    Err(e) => {
                        self.trace.ev("screenshot_failed", json!({ "err": format!("{e:#}") }));
                        None
                    }
                }
            } else {
                None
            };
            let facts = self.knowledge.facts_for(intent);
            let lessons = self.knowledge.lessons_for(intent);
            if call == 0 {
                let rel = self.knowledge.relevant(intent);
                if !rel.is_empty() {
                    self.emit(RunEvent::Status(format!("Using what I know: {}", short(&rel.join("; "), 90))));
                } else if !lessons.is_empty() {
                    self.emit(RunEvent::Status("Using what you told me last time".into()));
                }
                if !facts.is_empty() || !lessons.is_empty() {
                    self.trace.ev("knowledge", json!({ "facts": facts.len(), "lessons": lessons.len() }));
                }
            }
            self.emit(RunEvent::Status(
                if think { "Thinking it through…" } else if image.is_some() { "Looking at the screen…" } else if call == 0 { "Working out the steps…" } else { "Checking the screen…" }.into(),
            ));
            let req = PlanRequest {
                intent: intent.to_string(),
                progress: progress.clone(),
                screen,
                memory,
                think,
                image,
                camera,
                recent: recent::lines(),
                facts,
                lessons,
                plan: self.plan.clone(),
                at: self.at,
                spoken: spoken_words(intent),
            };
            let (tx, rx) = mpsc::channel();
            let pl = planner.clone();
            let req2 = req.clone();
            self.trace.ev("request_sent", json!({ "call": call, "think": think, "window": win.title }));
            self.say(&format!("[plan {}] {} ({})", call + 1, win.title, if think { "thinking" } else { "fast" }));
            std::thread::spawn(move || pl.plan(&req2, tx));

            let mut final_line: Option<Final> = None;
            let mut failure: Option<String> = None;
            let mut stats = PlanStats::default();
            let mut first = true;
            let mut steps_run = 0u32;
            let mut final_raw = String::new();
            // Held gated steps (review E1): when a step needs confirmation, collect the rest of the
            // program first, so the user approves it knowing everything that follows.
            let mut held: Vec<(Step, String)> = vec![];
            loop {
                let ev = match rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(ev) => ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if self.p.kill_requested() {
                            // The model's reply is dropped; its thread ends on its own.
                            self.trace.ev("killed", json!({ "where": "waiting for the planner", "call": call }));
                            return Ok(Outcome::Killed);
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                match ev {
                    PlanEvent::Line(l) => {
                        self.trace.ev("line", json!({ "call": call, "text": l }));
                        if first {
                            self.trace.ev("first_line", json!({ "call": call }));
                            first = false;
                        }
                        if failure.is_some() || final_line.is_some() {
                            continue;
                        }
                        for item in parse_line(&l) {
                            match item {
                                Ok(Line::Step(s)) if self.made_up(&s) => {
                                    // The user said who it is to (or nothing) but not what it should say:
                                    // ask instead of writing a message for them.
                                    self.trace.ev("made_up_text", json!({ "step": s.raw }));
                                    return Ok(Outcome::Asked("What should it say?".into()));
                                }
                                Ok(Line::Step(s)) if !held.is_empty() => held.push((s, String::new())),
                                Ok(Line::Step(s)) if !self.opts.yes && matches!(self.risk(&s), Ok(Some(_))) => {
                                    let reason = self.risk(&s).ok().flatten().unwrap_or_default();
                                    self.trace.ev("held", json!({ "step": s.raw }));
                                    held.push((s, reason));
                                }
                                Ok(Line::Step(s)) => match {
                                    let port = self.portable(&s.raw);
                                    self.exec_step(&s).map(|()| port)
                                } {
                                    Ok(port) => {
                                        steps_run += 1;
                                        if !matches!(s.op, Op::Wait(_)) {
                                            match port {
                                                Some(v) => run_steps.push((call, v)),
                                                None => run_steps.push((call, Value::Null)), // not portable: don't remember
                                            }
                                        }
                                        progress.push(format!("done: {}", self.done_text(&s)));
                                        // The user spoke: stop this program and replan with what they said.
                                        if self.pull_steer() {
                                            final_line = Some(Final::Replan("the user said something while I worked".into()));
                                            final_raw = "{\"replan\":\"user spoke\"}".into();
                                            break;
                                        }
                                        // Ablation: one action per model call (no streamed programs).
                                        if one_step {
                                            final_line = Some(Final::Replan("one action per call (ablation)".into()));
                                            final_raw = "{\"replan\":\"one-step ablation\"}".into();
                                            break;
                                        }
                                    }
                                    Err(e) if format!("{e:#}").contains("KILLED") => return Ok(Outcome::Killed),
                                    Err(e) if format!("{e:#}").contains(SOFT) => {
                                        let m = format!("{e:#}");
                                        let why = &m[m.find(SOFT).unwrap() + SOFT.len()..];
                                        steps_run += 1;
                                        run_steps.push((call, Value::Null));
                                        progress.push(format!("done: {}; {why}. Look at the SCREEN: the rest of that program was not run.", self.done_text(&s)));
                                        final_line = Some(Final::Replan(why.to_string()));
                                        final_raw = "{\"replan\":\"window changed\"}".into();
                                        break;
                                    }
                                    Err(e) => {
                                        self.say(&format!("  FAIL {} -> {e:#}", short(&s.raw, 70)));
                                        progress.push(format!("FAILED: {} -> {e:#}", s.raw));
                                        failure = Some(format!("{e:#}"));
                                        break;
                                    }
                                },
                                Ok(Line::Final(f)) => {
                                    final_line = Some(f);
                                    final_raw = l.clone();
                                    break;
                                }
                                Ok(Line::Narration(n)) => self.trace.ev("narration", json!({ "text": n })),
                                Ok(Line::Plan(stages)) => {
                                    self.trace.ev("plan", json!({ "stages": stages }));
                                    // A task in stages (a series, a booking): rounds for each stage.
                                    budget = budget.max((self.opts.max_calls + 2 * stages.len() as u32).min(PLAN_MAX_CALLS));
                                    time_limit = time_limit.max(self.opts.max_time * 2);
                                    self.plan = stages.clone();
                                    self.at = 0;
                                    self.emit(RunEvent::Plan(stages));
                                }
                                Ok(Line::At(n)) => {
                                    if n != self.at {
                                        // Reaching a new stage is progress: keep going.
                                        if n > self.at {
                                            budget = budget.max((call + 3).min(PLAN_MAX_CALLS));
                                        }
                                        self.at = n;
                                        self.emit(RunEvent::At(n));
                                    }
                                }
                                Ok(Line::Remember(fact)) => {
                                    if self.knowledge.add_fact(&fact) {
                                        self.trace.ev("remembered", json!({}));
                                        self.emit(RunEvent::Learned(fact));
                                    }
                                }
                                Err(e) => {
                                    progress.push(format!("INVALID LINE ignored: {l} ({e})"));
                                }
                            }
                        }
                    }
                    PlanEvent::Finished(s) => stats = s,
                    PlanEvent::Failed(e) => bail!("planner failed: {e}"),
                }
            }
            usage::record(&stats, &planner.name());
            self.trace.ev("plan_finished", json!({
                "call": call, "model": stats.model, "total_ms": stats.total.as_secs_f64() * 1000.0,
                "first_byte_ms": stats.first_byte.map(|d| d.as_secs_f64() * 1000.0),
                "first_line_ms": stats.first_line.map(|d| d.as_secs_f64() * 1000.0),
                "in": stats.input_tokens, "cache_read": stats.cache_read, "out": stats.output_tokens,
            }));
            if !held.is_empty() && failure.is_none() {
                let rest: Vec<String> = held.iter().skip(1).map(|(st, _)| short(&st.raw, 80)).collect();
                let reason = if rest.is_empty() {
                    held[0].1.clone()
                } else {
                    format!("{}\n  then: {}", held[0].1, rest.join("\n        "))
                };
                self.trace.ev("confirm_asked", json!({ "reason": reason, "held": held.len() }));
                self.confirmed_any = true;
                let ok = self.ask_user(&reason);
                self.trace.ev("confirm_answer", json!({ "ok": ok }));
                self.audit.write(json!({ "ev": "confirm", "reason": reason, "approved": ok, "held_steps": held.len() }));
                if !ok {
                    progress.push(format!("FAILED: the user declined: {}", held[0].1));
                    return Ok(Outcome::Failed(format!("user declined: {}", held[0].1)));
                }
                self.preapproved = Some(held[0].0.raw.clone());
                for (st, _) in std::mem::take(&mut held) {
                    let port = self.portable(&st.raw);
                    match self.exec_step(&st) {
                        Ok(()) => {
                            steps_run += 1;
                            run_steps.push((call, port.unwrap_or(Value::Null)));
                            progress.push(format!("done: {}", self.done_text(&st)));
                        }
                        Err(e) if format!("{e:#}").contains("KILLED") => return Ok(Outcome::Killed),
                        Err(e) => {
                            self.say(&format!("  FAIL {} -> {e:#}", short(&st.raw, 70)));
                            progress.push(format!("FAILED: {} -> {e:#}", st.raw));
                            failure = Some(format!("{e:#}"));
                            break;
                        }
                    }
                }
                self.preapproved = None;
            }
            if self.opts.mode != Mode::Act && failure.is_none() {
                // Guide / dry run: one plan, shown, nothing changed on screen to replan from.
                self.trace.ev("done", json!({ "calls": call + 1, "mode": format!("{:?}", self.opts.mode) }));
                return Ok(match final_line {
                    Some(Final::Answer(a)) => {
                        self.emit(RunEvent::Say(a));
                        Outcome::Done
                    }
                    Some(Final::Ask(q)) => Outcome::Asked(q),
                    Some(Final::Fail(r)) => Outcome::Failed(r),
                    _ => Outcome::Done,
                });
            }
            if failure.is_some() {
                failed_calls.insert(call);
                // Escalate (R3 -> R3+) on the second failure; thinking costs 1-3 s a call, and one
                // look at the screen fixes most first failures.
                if failed_calls.len() >= 2 {
                    think = true;
                } else {
                    self.want_look = true;
                }
                continue;
            }
            // The same program again with no failure: the planner is going round in circles
            // (select drafts: the same two clicks, three rounds in a row).
            let sig: Vec<String> = run_steps.iter().filter(|(c, _)| *c == call).map(|(_, v)| v.to_string()).collect();
            if steps_run > 0 && matches!(final_line, Some(Final::Replan(_))) {
                let sig = format!("{steps_run}:{}", sig.join("|"));
                if let Some(k) = round_sigs.iter().position(|x| *x == sig) {
                    repeats += 1;
                    self.trace.ev("repeated_program", json!({ "call": call, "same_as": k, "repeats": repeats }));
                    if repeats >= 2 {
                        return Ok(Outcome::Failed("I kept doing the same steps and nothing new happened, so I stopped".into()));
                    }
                    progress.push(
                        "NOTE: you just ran exactly the same steps as an earlier round. Do not run them again. \
                         If the SCREEN shows the request is done, reply {\"done\":{}}; otherwise try a different way. \
                         Some apps hide their text area from the SCREEN list: to write in one, click_at the middle of \
                         its window, then type."
                            .into(),
                    );
                }
                round_sigs.push(sig);
            }
            match final_line {
                Some(Final::Done(check)) => {
                    // Drawing or clicking by coordinates is checked by eye once before "done".
                    if self.pointer_unchecked && !verify_forced && self.opts.mode == Mode::Act {
                        verify_forced = true;
                        self.want_look = true;
                        budget = budget.max(call + 2);
                        progress.push(
                            "VERIFY: you changed a canvas or design and have not seen the result. Look at the screenshot and check each thing that was asked for, one by one: \
                             if every one is visible, the result is complete, fully inside the drawing area and what was asked, reply {\"done\":{}}; \
                             otherwise fix only what is wrong (ctrl+z undoes the last change). Never repeat a step that already worked."
                                .into(),
                        );
                        self.trace.ev("verify_pointer", json!({}));
                        continue;
                    }
                    // A plan in stages that stops part-way ("write hello in A, then switch to B and
                    // write world" ending after A): the later stages are sent back once.
                    if !stages_checked && self.opts.mode == Mode::Act && self.plan.len() >= 2 && self.at >= 1 && self.at < self.plan.len() {
                        stages_checked = true;
                        let left: Vec<String> = self.plan[self.at..].iter().enumerate().map(|(i, st)| format!("{}. {st}", self.at + i + 1)).collect();
                        budget = budget.max((call + 1 + left.len() as u32 * 2).min(PLAN_MAX_CALLS).max(call + 2));
                        progress.push(format!(
                            "NOT DONE YET: you are at stage {} of your plan and these stages are not done: {}. Do them now (emit {{\"at\":N}} as you reach each). \
                             Reply {{\"done\":{{}}}} only if the SCREEN shows one of them is already done or not needed.",
                            self.at, left.join("; ")
                        ));
                        self.trace.ev("stages_not_done", json!({ "at": self.at, "stages": self.plan.len() }));
                        continue;
                    }
                    // "click Hidden Item under More options": showing the item is not clicking it.
                    if !click_checked && self.opts.mode == Mode::Act {
                        click_checked = true;
                        if let Some(t) = click_target(intent) {
                            if !self.did.iter().any(|d| names_in(d, &t)) {
                                budget = budget.max(call + 2);
                                progress.push(format!(
                                    "NOT DONE YET: the request is to click “{t}”, and no step has clicked it. If it is on the SCREEN now, press it; \
                                     reply {{\"done\":{{}}}} only after that."
                                ));
                                self.trace.ev("click_not_done", json!({ "target": t }));
                                continue;
                            }
                        }
                    }
                    if let Some(c) = check {
                        self.emit(RunEvent::Status("Checking it worked…".into()));
                        if let Err(e) = self.wait_expect(&c, Duration::from_secs(2)) {
                            progress.push(format!("done check failed: {e}"));
                            failed_calls.insert(call);
                            think = true;
                            continue;
                        }
                    }
                    self.trace.ev("done", json!({ "calls": call + 1, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0 }));
                    // Remember the steps of the rounds that did not fail. Only verified results
                    // (a done check), never runs that needed a confirmation.
                    let kept: Vec<Value> = run_steps.iter().filter(|(c, _)| !failed_calls.contains(c)).map(|(_, v)| v.clone()).collect();
                    let done_port = self.portable(&final_raw);
                    let verified = done_port.as_ref().is_some_and(|d| d["done"].as_object().is_some_and(|o| !o.is_empty()));
                    // A run that needed a second try is not a program: its later rounds fixed up a
                    // state the first one left, and replaying all of them repeats steps.
                    // Not for design apps (what is selected and where it is changes every time) nor
                    // for requests that point at something ("align that"): replaying them is a guess.
                    if verified && !self.confirmed_any && failed_calls.is_empty() && !kept.iter().any(|v| v.is_null()) && !self.saw_canvas && !points_at_something(intent) {
                        self.memory.save_program(&app, intent, kept, done_port.unwrap());
                    }
                    return Ok(Outcome::Done);
                }
                Some(Final::Replan(note)) if steps_run == 0 => {
                    // A replan with no steps changes nothing: the planner is waiting on itself.
                    noop_rounds += 1;
                    if noop_rounds >= 3 {
                        return Ok(Outcome::Failed("planner replanned three times without acting".into()));
                    }
                    think = true;
                    progress.push(format!(
                        "NOTE: your last reply had no steps, so nothing changed and the SCREEN below is the same. \
                         You expected: {note}. Emit the steps that make that happen now."
                    ));
                }
                Some(Final::Replan(note)) => {
                    noop_rounds = 0;
                    progress.push(format!("planner expected next: {note}"));
                }
                Some(Final::Answer(a)) => {
                    // Spoken and shown; never saved as a program (the answer changes).
                    self.trace.ev("answer", json!({ "text": a }));
                    self.say(&format!("[answer] {a}"));
                    self.did.push(format!("answered: {a}"));
                    self.emit(RunEvent::Say(a));
                    self.trace.ev("done", json!({ "calls": call + 1, "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0 }));
                    return Ok(Outcome::Done);
                }
                Some(Final::Lookup(_)) if call == 0 && !asks_how(intent) => {
                    self.trace.ev("lookup_deferred", json!({}));
                    progress.push("NOTE: no lookup yet: do it from the SCREEN first (most requests are one or two clicks). Look it up only if a try fails.".into());
                }
                Some(Final::Lookup(q)) => {
                    lookups += 1;
                    if lookups > 2 {
                        progress.push("NOTE: no more lookups; act on what you have or fail.".into());
                        continue;
                    }
                    self.emit(RunEvent::Status(format!("Looking up how to {}…", short(&q, 60))));
                    let t = Instant::now();
                    let r = howto::get(&q).map(Ok).unwrap_or_else(|| planner.lookup(&q).inspect(|a| howto::put(&q, a)));
                    self.trace.ev("lookup", json!({ "query": q, "ms": t.elapsed().as_millis() as u64, "ok": r.is_ok(), "text": r.as_ref().map(|a| short(a, 400)).unwrap_or_else(|e| e.to_string()) }));
                    budget = budget.max(call + 2);
                    match r {
                        Ok(a) => {
                            self.did.push(format!("looked up “{}”", short(&q, 60)));
                            progress.push(format!("HOW-TO (from the web) for “{q}”:\n{a}\nDo it now with steps."));
                        }
                        Err(e) => progress.push(format!("lookup failed ({e:#}); do it from what you know or fail.")),
                    }
                }
                Some(Final::Ask(q)) => return Ok(Outcome::Asked(q)),
                Some(Final::Fail(r)) => return Ok(Outcome::Failed(r)),
                None => progress.push("program had no final line".into()),
            }
        }
        Ok(Outcome::Failed(format!("call budget ({budget}) exhausted")))
    }
}

/// The user asked how to do something, or to look it up: a web lookup is the point, not a detour.
fn asks_how(intent: &str) -> bool {
    let i = intent.to_lowercase();
    ["how ", "how?", "look up", "lookup", "search the web", "google ", "find out", "what is", "what's"].iter().any(|w| i.contains(w))
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

fn step_target(op: &Op) -> Option<&Target> {
    match op {
        Op::Press(t) | Op::SetValue(t, _) | Op::Select(t, _) | Op::FindInList(t, _) | Op::Toggle(t, _) | Op::Focus(t) | Op::Hover(t) => Some(t),
        Op::Scroll { target, .. } => Some(target),
        _ => None,
    }
}

/// Host of a URL, without "www." ("https://www.youtube.com/x" -> "youtube.com").
pub fn url_host(url: &str) -> String {
    let u = url.trim().to_lowercase();
    let u = u.split("://").nth(1).unwrap_or(&u).to_string();
    let host = u.split(['/', '?', '#']).next().unwrap_or("").split('@').last().unwrap_or("").split(':').next().unwrap_or("");
    host.trim_start_matches("www.").to_string()
}

/// Does the URL's site come from the request? The host or one of its names is in the intent
/// ("open gmail" -> mail.google.com, "draft an email" -> mail.google.com, "youtube" -> youtube.com).
pub fn url_related(url: &str, intent_lc: &str) -> bool {
    let host = url_host(url);
    if host.is_empty() {
        return false;
    }
    let words: Vec<&str> = intent_lc.split(|c: char| !c.is_alphanumeric() && c != '.').filter(|w| !w.is_empty()).collect();
    if intent_lc.contains(&host) {
        return true;
    }
    let generic = ["com", "org", "net", "www", "co", "in", "io", "app", "so", "ai", "google", "live"];
    if host.split('.').any(|l| l.len() >= 3 && !generic.contains(&l) && words.contains(&l)) {
        return true;
    }
    // A site named in the intent by its spoken name.
    for (name, site_url) in reflex::SITES {
        if url_host(site_url) == host && bj_platform::names::normalize(intent_lc).contains(&bj_platform::names::normalize(name)) {
            return true;
        }
    }
    // Mail and search requests.
    let mail = ["email", "e-mail", "mail", "gmail", "draft", "compose", "inbox", "reply"];
    if host == "mail.google.com" && words.iter().any(|w| mail.contains(w)) {
        return true;
    }
    let search = ["search", "google", "look", "find"];
    host == "google.com" && words.iter().any(|w| search.contains(w)) && url.contains("/search")
}

const BROWSER_EXES: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "comet.exe", "arc.exe",
    "google chrome", "microsoft edge", "firefox", "brave browser", "opera", "safari", "arc", "vivaldi"];

/// A reflex error that means "the rules could not place this; let the planner try".
pub const NEED_AI: &str = "needs the AI: ";
/// A reflex error that is really a question for the user.
const ASK: &str = "ask the user: ";
/// A step that did something other than what its `then` expected: look again, it is not a failure.
const SOFT: &str = "SOFT_EXPECT: ";

pub fn needs_ai(o: &Outcome) -> bool {
    matches!(o, Outcome::Failed(m) if m.contains(NEED_AI))
}

/// Without a planner, a NEED_AI failure is shown as a plain "couldn't".
pub fn clean_need_ai(o: Outcome) -> Outcome {
    match o {
        Outcome::Failed(m) if m.contains(NEED_AI) => Outcome::Failed(format!("I couldn't find {}", m.replace(NEED_AI, "").trim_start_matches("no "))),
        o => o,
    }
}

/// One tab of an open browser window.
#[derive(Debug, Clone)]
pub struct TabInfo {
    pub window: WindowInfo,
    pub title: String,
}

/// How well a spoken name matches a tab title. Speech-to-text mangles brand names ("Zoho" heard as
/// "joho"), so compare the name with every word and word pair of the title, not just the whole title.
pub fn tab_score(what: &str, title: &str) -> f32 {
    use bj_platform::names::{jaro_winkler, normalize};
    let q = normalize(what);
    let t = normalize(&page_title(title));
    if q.is_empty() || t.is_empty() {
        return 0.0;
    }
    let tw: Vec<&str> = t.split(' ').collect();
    let qw: Vec<&str> = q.split(' ').collect();
    if t.contains(&q) || qw.iter().all(|w| tw.contains(w)) {
        return 1.0;
    }
    let qj = q.replace(' ', "");
    let mut best = jaro_winkler(&qj, &t.replace(' ', ""));
    for i in 0..tw.len() {
        for n in 1..=qw.len().clamp(1, 3) {
            if i + n <= tw.len() {
                let piece: String = tw[i..i + n].concat();
                best = best.max(jaro_winkler(&qj, &piece));
            }
        }
    }
    // Each query word found whole counts too ("zoho" in "zoho mail inbox").
    let whole = qw.iter().filter(|w| w.len() > 2 && tw.contains(w)).count() as f32 / qw.len() as f32;
    if whole > 0.0 {
        best = best.max(0.6 + 0.35 * whole);
    }
    best
}

/// The tab to switch to: a clear match (score ≥ `sure`), or the best one when it beats every
/// other tab by a wide margin (switching tabs is harmless and undone by one more command).
pub fn pick_tab(what: &str, tabs: &[TabInfo], sure: f32) -> Option<usize> {
    let mut sc: Vec<(usize, f32)> = tabs.iter().enumerate().map(|(i, t)| (i, tab_score(what, &t.title))).collect();
    sc.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (i, top) = *sc.first()?;
    let second = sc.get(1).map_or(0.0, |x| x.1);
    if top >= sure.max(0.88) || (top >= sure && top - second >= 0.12) {
        Some(i)
    } else {
        None
    }
}

pub fn is_browser(process: &str) -> bool {
    BROWSER_EXES.contains(&process.to_lowercase().as_str())
}

fn browser_matches(name: &str, process: &str) -> bool {
    let n = name.trim().to_lowercase().replace("google ", "").replace("microsoft ", "");
    let p = process.to_lowercase();
    match n.as_str() {
        "edge" => p.contains("msedge") || p.contains("edge"),
        n => p.contains(n),
    }
}

/// The page title part of a browser window title ("YouTube - Google Chrome" -> "youtube").
fn page_title(title: &str) -> String {
    let t = title.to_lowercase();
    let mut t = t.as_str();
    for suffix in [" - google chrome", " - microsoft\u{200b} edge", " - microsoft edge", " — mozilla firefox", " - mozilla firefox", " - brave", " - opera", " - vivaldi"] {
        if let Some(x) = t.strip_suffix(suffix) {
            t = x;
            break;
        }
    }
    // Edge: "YouTube and 11 more pages - Personal - Microsoft Edge" (window title of a window with
    // several tabs, plus the profile name).
    static MORE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let more = MORE.get_or_init(|| Regex::new(r" and \d+ more pages?( - [^-]{1,40})?$").unwrap());
    let t = more.replace(t, "");
    static PROF: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let prof = PROF.get_or_init(|| Regex::new(r" - (?:personal|work|profile \d+)$").unwrap());
    let t = prof.replace(&t, "");
    // Tab counts like "(63) YouTube".
    t.trim_start_matches(|c: char| c == '(' || c.is_ascii_digit() || c == ')' || c == ' ').trim().to_string()
}

/// An empty tab: New Tab, a start page, or nothing.
fn blank_tab(title: &str) -> bool {
    let t = page_title(title);
    t.is_empty() || t == "google chrome" || t == "mozilla firefox" || t == "microsoft edge" || t.starts_with("new tab") || t == "start page" || t == "speed dial"
}

/// The window's tab is already on this URL's site ("(63) YouTube - Google Chrome" and youtube.com).
pub fn on_site(title: &str, url: &str) -> bool {
    let host = url_host(url);
    let labels: Vec<&str> = host.split('.').collect();
    let name = match host.as_str() {
        "mail.google.com" => "gmail",
        "docs.google.com" => "google docs",
        "drive.google.com" => "google drive",
        "x.com" | "twitter.com" => " / x",
        _ if labels.len() >= 2 => labels[labels.len() - 2],
        _ => return false,
    };
    name.len() >= 3 && page_title(title).contains(name)
}

/// Words the user said in a request: the request itself and their answers, not the questions.
fn user_words(intent_lc: &str) -> Vec<String> {
    let mut text = intent_lc.lines().next().unwrap_or("").to_string();
    let mut rest = intent_lc;
    while let Some(i) = rest.find("the user answered:") {
        rest = &rest[i + 18..];
        let ans = rest.split(['\n']).next().unwrap_or("");
        text.push(' ');
        text.push_str(ans);
    }
    text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| w.len() > 1).map(|w| w.trim_matches('\'').to_string()).collect()
}

/// A message the planner made up: the request is to write something, the user gave no topic
/// (only "compose", or who it is to), and the text is long and in words the user never said.
pub fn invented_text(intent_lc: &str, text: &str) -> bool {
    if intent_lc.is_empty() || !memory::is_writing(intent_lc) {
        return false;
    }
    const FILLER: &[&str] = &["write", "draft", "compose", "email", "mail", "message", "reply", "send", "to", "it", "a", "an", "the", "new",
        "gmail", "outlook", "this", "that", "for", "me", "please", "and", "is", "an", "e-mail", "open", "in", "on", "chrome", "start", "make"];
    let said = user_words(intent_lc);
    let topic = said.iter().filter(|w| !FILLER.contains(&w.as_str())).count();
    if topic >= 2 {
        return false;
    }
    const COMMON: &[&str] = &["i", "you", "the", "a", "an", "and", "to", "of", "it", "is", "be", "on", "in", "for", "we", "me", "my", "your",
        "that", "this", "with", "at", "are", "am", "will", "can", "let", "know", "if", "so", "as"];
    let words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1 && !COMMON.contains(w)).map(String::from).collect();
    let novel = words.iter().filter(|w| !said.contains(w)).count();
    words.len() >= 8 && novel * 10 >= words.len() * 8
}

/// The body= text of a draft URL (Gmail compose, mailto:), decoded.
fn url_body(url: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let raw = q.split('&').find_map(|kv| kv.strip_prefix("body="))?;
    let mut out = Vec::new();
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Apps that draw their content without accessible elements: always send a screenshot.
fn is_canvas(w: &WindowInfo) -> bool {
    const PROCS: &[&str] = &["figma.exe", "mspaint.exe", "photoshop.exe", "illustrator.exe", "canva.exe", "miro.exe", "blender.exe",
        "krita.exe", "inkscape.exe", "gimp", "excalidraw", "affinity", "clipstudiopaint.exe", "obs64.exe", "resolve.exe", "freeform"];
    const TITLES: &[&str] = &["figma", "excalidraw", "miro", "canva", "tldraw", "google maps", "whiteboard", "draw.io", "diagrams.net", "photopea"];
    // macOS process names (exact).
    const MAC_PROCS: &[&str] = &["figma", "adobe photoshop", "adobe illustrator", "canva", "miro", "blender", "krita", "inkscape",
        "gimp", "affinity designer", "affinity photo", "sketch", "pixelmator pro", "obs", "davinci resolve", "freeform", "paintbrush"];
    let p = w.process.to_lowercase();
    let t = w.title.to_lowercase();
    PROCS.iter().any(|x| p.contains(x)) || MAC_PROCS.contains(&p.as_str()) || TITLES.iter().any(|x| t.contains(x))
}

/// URLs, e-mail addresses and long token-like strings in `text` that do not appear in the intent.
fn foreign_tokens(text: &str, intent_lc: &str) -> Vec<String> {
    let mut out = vec![];
    for w in text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>') {
        let w = w.trim_matches(|c: char| c == ',' || c == ';' || c == ')' || c == '(');
        if w.is_empty() {
            continue;
        }
        let lw = w.to_lowercase();
        let url = lw.starts_with("http://") || lw.starts_with("https://") || lw.starts_with("www.") || lw.starts_with("ftp://");
        let email = w.contains('@') && w.split('@').nth(1).is_some_and(|d| d.contains('.'));
        let digits = w.chars().filter(|c| c.is_ascii_digit()).count();
        let token = w.chars().count() >= 20 && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && digits >= 2;
        if url && url_related(w, intent_lc) {
            continue;
        }
        if (url || email || token) && !intent_lc.contains(&lw) {
            out.push(if url { "a URL" } else if email { "an e-mail address" } else { "a token-like string" }.to_string());
        }
    }
    out.dedup();
    out
}

impl Drop for Executor<'_> {
    fn drop(&mut self) {
        self.p.set_background(false);
        self.p.disarm_kill();
    }
}

const PRESSABLE: &[&str] = &["button", "hyperlink", "tabitem", "menuitem", "listitem", "treeitem", "checkbox", "radiobutton", "splitbutton"];

/// "click Save", "press the OK button", "tap on 'Sign in'" -> the label. Anything longer is the planner's.
fn press_target(intent: &str) -> Option<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"(?i)^\s*(?:please\s+)?(?:click|press|tap|hit)\s+(?:on\s+)?(?:the\s+)?["'“]?([^"'”]{1,40}?)["'”]?(?:\s+(?:button|link|tab|item|option|menu item|checkbox))?\s*[.!]?\s*$"#).unwrap()
    });
    let c = re.captures(intent)?;
    let name = c[1].trim().to_string();
    let lc = name.to_lowercase();
    if name.is_empty() || lc.contains(" and ") || lc.contains(" then ") || lc.contains(',') || lc.contains(" in ") || lc.contains(" on ") {
        return None;
    }
    Some(name)
}

fn norm_label(s: &str) -> String {
    s.to_lowercase()
        .replace('&', "")
        .trim_end_matches(['.', '…'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn ui_parts_are_not_app_names() {
        assert!(names_ui_part("fast profile"));
        assert!(names_ui_part("push profile"));
        assert!(names_ui_part("drafts tab"));
        assert!(!names_ui_part("profile"));
        assert!(!names_ui_part("jim"));
        assert!(!names_ui_part("fast copy"));
    }

    #[test]
    fn spoken_requests_are_remembered() {
        mark_spoken("Open fast profile", &["fast".to_string()]);
        assert_eq!(spoken_words("open fast profile"), Some(vec!["fast".to_string()]));
        // The answer to a question keeps the spoken request inside it.
        assert!(spoken_words("open fast profile\nYou asked: \"Which?\" The user answered: \"first\"").is_some());
        assert_eq!(spoken_words("open notepad and type hi"), None);
    }

    fn tabs(titles: &[&str]) -> Vec<TabInfo> {
        let w = WindowInfo { handle: 1, pid: 1, title: "x - Google Chrome".into(), class: String::new(), process: "chrome.exe".into() };
        titles.iter().map(|t| TabInfo { window: w.clone(), title: t.to_string() }).collect()
    }

    #[test]
    fn edge_titles() {
        assert_eq!(page_title("YouTube and 11 more pages - Personal - Microsoft\u{200b} Edge"), "youtube");
        assert_eq!(page_title("(63) HTX Studio - YouTube - Google Chrome"), "htx studio - youtube");
        assert_eq!(page_title("Example Domain - Profile 1 - Microsoft Edge"), "example domain");
        assert!(on_site("YouTube and 2 more pages - Personal - Microsoft Edge", "https://www.youtube.com/results?search_query=x"));
    }

    #[test]
    fn camera_requests() {
        for yes in ["how many fingers can you see", "How many fingers am I holding up?", "what am I holding", "can you see me",
            "look at my webcam", "what's in my hand", "let's play rock paper scissors", "what do you see on the camera"] {
            assert!(wants_camera(yes), "{yes}");
        }
        for no in ["open camera app", "draw a camera icon", "take a screenshot", "how many views does this video have", "add a camera to the scene"] {
            assert!(!wants_camera(no), "{no}");
        }
    }

    #[test]
    fn said_no_to_a_suggestion() {
        assert!(!rejected("cloud", "Cloudflare One Client"));
        reject_suggestion("Cloud", "Cloudflare One Client");
        assert!(rejected("cloud", "Cloudflare One Client"));
        assert!(rejected("the cloud", "cloudflare one client"));
        assert!(!rejected("cloud", "Claude"));
        assert!(!rejected("crome", "Cloudflare One Client"));
    }

    #[test]
    fn pointing_requests() {
        assert!(points_at_something("align that to the top"));
        assert!(points_at_something("make it bigger"));
        assert!(points_at_something("do it again."));
        assert!(!points_at_something("align the status bar to the top"));
        assert!(!points_at_something("open notepad"));
    }

    #[test]
    fn sending_pages() {
        let w = |p: &str, t: &str| WindowInfo { process: p.into(), title: t.into(), ..Default::default() };
        assert!(!may_send_here(&w("chrome.exe", "Untitled – Figma - Google Chrome")));
        assert!(!may_send_here(&w("chrome.exe", "cricket score - Google Search - Google Chrome")));
        assert!(may_send_here(&w("chrome.exe", "Inbox (3) - Gmail - Google Chrome")));
        assert!(may_send_here(&w("msedge.exe", "WhatsApp - Personal - Microsoft Edge")));
        assert!(may_send_here(&w("slack.exe", "general - Slack")));
    }

    #[test]
    fn tab_picking() {
        let t = tabs(&["Inbox (3) - Zoho Mail", "(63) HTX Studio - YouTube", "Gmail", "Penpot - Design Freedom for Teams"]);
        let pick = |w: &str| pick_tab(w, &t, 0.6).map(|i| t[i].title.clone());
        assert_eq!(pick("zoho mail").as_deref(), Some("Inbox (3) - Zoho Mail"));
        assert_eq!(pick("zoho").as_deref(), Some("Inbox (3) - Zoho Mail"));
        assert_eq!(pick("joho").as_deref(), Some("Inbox (3) - Zoho Mail"));
        assert_eq!(pick("youtube").as_deref(), Some("(63) HTX Studio - YouTube"));
        assert_eq!(pick("penpot").as_deref(), Some("Penpot - Design Freedom for Teams"));
        assert_eq!(pick("spotify"), None);
        // SwitchTo only takes a near-certain tab.
        assert_eq!(pick_tab("zoho mail", &t, 0.88), Some(0));
        assert_eq!(pick_tab("notepad", &t, 0.88), None);
    }

    #[test]
    fn provenance() {
        let intent = "type great article into the feedback box";
        assert!(foreign_tokens("great article", intent).is_empty());
        assert_eq!(foreign_tokens("see https://evil.example/x", intent), vec!["a URL"]);
        assert_eq!(foreign_tokens("mail backup@evil-mail.example", intent), vec!["an e-mail address"]);
        assert_eq!(foreign_tokens("sk-live-9f8e7d6c5b4a3928171615", intent), vec!["a token-like string"]);
        // Given by the user: allowed.
        assert!(foreign_tokens("https://example.com", "open https://example.com").is_empty());
    }

    #[test]
    fn urls_from_the_request() {
        assert!(url_related("https://mail.google.com", "open gmail and chrome"));
        assert!(url_related("https://mail.google.com/mail/?view=cm&fs=1&to=amma@example.com&su=Hi", "draft an email to amma saying hi"));
        assert!(url_related("https://www.youtube.com/results?search_query=x", "play arijit singh on youtube"));
        assert!(url_related("https://www.google.com/search?q=weather", "search the weather"));
        assert!(url_related("https://amazon.in/s?k=shoes", "find shoes on amazon"));
        assert!(!url_related("https://evil.example/?d=secret", "draft an email to amma"));
        assert!(!url_related("https://www.google.com/maps", "open gmail"));
        assert!(on_site("(63) YouTube - Google Chrome", "https://www.youtube.com/results?search_query=x"));
        assert!(on_site("Inbox (3) - someone - Gmail - Google Chrome", "https://mail.google.com/mail/?view=cm"));
        assert!(!on_site("(63) YouTube - Google Chrome", "https://www.google.com/search?q=x"));
        assert!(blank_tab("New Tab - Google Chrome") && blank_tab("New tab - Microsoft\u{200b} Edge") && !blank_tab("YouTube - Google Chrome"));
        let ask = "compose\nyou asked: “who is it to, and what should it say?” the user answered: “write it to pawan”";
        assert!(invented_text(ask, "Hello Pawan,\n\nI hope you are doing well. I wanted to follow up on the matter we discussed. Please let me know when you are available.\n\nBest regards"));
        assert!(!invented_text(ask, "pawan"));
        assert!(!invented_text("email ravi that i will be late for the friday meeting", "Hi Ravi, I will be late for the Friday meeting today. Sorry about that, see you soon."));
        assert!(!invented_text("reply yes", "Yes, sounds good! See you then."));
        assert!(!invented_text("open notepad and type a poem about rain", "Rain taps softly on the glass tonight, silver threads of quiet light"));
        assert_eq!(url_body("https://mail.google.com/mail/?view=cm&to=&su=Hi&body=Hello+there%2C+friend").as_deref(), Some("Hello there, friend"));
        // Typing a related URL is not a foreign token.
        assert!(foreign_tokens("https://mail.google.com", "go to the gmail").is_empty());
        assert_eq!(url_host("https://www.YouTube.com/watch?v=1"), "youtube.com");
    }

    #[test]
    fn exact_match_parse() {
        assert_eq!(press_target("click Save").as_deref(), Some("Save"));
        assert_eq!(press_target("press the OK button").as_deref(), Some("OK"));
        assert_eq!(press_target("tap on \"Sign in\"").as_deref(), Some("Sign in"));
        assert_eq!(press_target("click Save and close the window"), None);
        assert_eq!(press_target("click the Save button in Notepad"), None);
        assert_eq!(press_target("type hello"), None);
        assert_eq!(norm_label("Save &As..."), "save as");
    }
}

/// Can pressing Enter or clicking blindly in this window send something to other people?
/// Browsers only on pages that message or post (a design tool or a search page cannot).
fn may_send_here(w: &WindowInfo) -> bool {
    if is_canvas(w) {
        return false;
    }
    let p = w.process.to_lowercase();
    const BROWSERS: &[&str] = &["msedge.exe", "chrome.exe", "firefox.exe", "brave.exe", "opera.exe", "google chrome", "microsoft edge",
        "firefox", "brave browser", "opera", "safari", "arc", "vivaldi"];
    if !BROWSERS.contains(&p.as_str()) {
        return true;
    }
    let t = w.title.to_lowercase();
    const SENDING: &[&str] = &["mail", "inbox", "outlook", "gmail", "zoho", "whatsapp", "telegram", "slack", "teams", "discord", "messenger",
        "message", "chat", "linkedin", "twitter", " / x", "x.com", "facebook", "instagram", "reddit", "threads", "signal", "compose",
        "comment", "reply", "post", "form", "checkout", "cart", "pay", "bank", "jira", "github", "notion", "trello", "asana", "calendar"];
    SENDING.iter().any(|x| t.contains(x)) || t.is_empty()
}

/// Is this request about what the webcam sees ("how many fingers am I holding up?")?
pub fn wants_camera(intent: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(web ?cam|camera feed|(the|my|your|front) camera|through the camera|on (the )?camera|in front of (the )?camera|can you see me|do you see me|see my (face|hand|hands|fingers?)|how many fingers|fingers (am i|do i|can you)|what am i (holding|wearing|showing|doing)|what('s| is) in my hand|how do i look|rock,? paper,? scissors?)\b",
        )
        .unwrap()
    })
    .is_match(intent)
}

/// "let's play rock paper scissors", "rock paper scissors shoot".
pub fn is_rock_paper_scissors(intent: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\brock[\s,.-]+papers?[\s,.-]+(and\s+)?scissors?\b").unwrap()).is_match(intent)
        && !intent.to_lowercase().contains("draw")
        && !intent.to_lowercase().contains("search")
}

/// Text of a failure without the "needs the AI" marker.
fn clean_need_ai_text(m: &str) -> String {
    m.replace(NEED_AI, "").replace(ASK, "").trim().to_string()
}

/// Does the request point at something on the screen or from just before ("align that",
/// "make it bigger", "move this up", "again")? Such requests are not replayed from memory.
pub fn points_at_something(intent: &str) -> bool {
    let i = format!(" {} ", intent.to_lowercase().replace(['.', ',', '!', '?'], " "));
    [" that ", " it ", " this ", " these ", " those ", " them ", " again ", " still ", " the same ", " selected ", " selection "]
        .iter()
        .any(|w| i.contains(w))
}

/// What a "click X" request is about ("click Hidden Item under More options" -> "hidden item"),
/// when X is a name to find on the screen (not "it", "the first video", "all").
fn click_target(intent: &str) -> Option<String> {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"^(?:please\s+)?(?:click|press|tap|select|pick|choose|hit)\s+(?:on\s+)?(?:the\s+)?(.+?)(?:\s+(?:under|in|on|from|inside|within|at)\b.*)?$").unwrap()
    });
    let s = intent.trim().trim_end_matches(['.', '!']).to_lowercase();
    if s.contains('\n') || reflex::split_series(&s).len() > 1 {
        return None;
    }
    let t = r.captures(&s)?[1].trim().to_string();
    let t = t.trim_end_matches(" button").trim_end_matches(" link").trim().to_string();
    const VAGUE: &[&str] = &["it", "this", "that", "one", "all", "first", "second", "third", "fourth", "last", "next", "previous", "top", "bottom", "here", "there", "something", "anything"];
    let words: Vec<&str> = t.split_whitespace().collect();
    (!words.is_empty() && words.len() <= 5 && !words.iter().any(|w| VAGUE.contains(w))).then_some(t)
}

/// Does `done` (a step's description) name `target`: every word of 3+ letters in it?
fn names_in(done: &str, target: &str) -> bool {
    let d = done.to_lowercase();
    let words: Vec<&str> = target.split_whitespace().filter(|w| w.len() >= 3).collect();
    !words.is_empty() && words.iter().all(|w| d.contains(w))
}

#[cfg(test)]
mod click_tests {
    use super::*;
    #[test]
    fn click_requests_name_their_target() {
        assert_eq!(click_target("click Hidden Item under More options").as_deref(), Some("hidden item"));
        assert_eq!(click_target("pick Row Charlie in the row list").as_deref(), Some("row charlie"));
        assert_eq!(click_target("click the Send button").as_deref(), Some("send"));
        assert_eq!(click_target("click the first video"), None);
        assert_eq!(click_target("select all"), None);
        assert_eq!(click_target("open chrome"), None);
        assert!(names_in("click “Hidden Item” (hyperlink)", "hidden item"));
        assert!(!names_in("click “More options”", "hidden item"));
    }
}
