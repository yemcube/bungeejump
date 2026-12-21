//! bj — bungeejump command line.
//!
//!   bj digest [--title SUBSTR] [--delay MS]     print the Screen Digest of a window
//!   bj run PROGRAM.jsonl [--title SUBSTR] [--yes] [--intent "..."]   (--intent: treat as planner output)
//!   bj "intent ..." [--yes] [--quiet] [--no-reflex]   plan and act (Esc aborts)
//!       [--guide]       point at each target on screen instead of clicking (you do it)
//!       [--dry-run]     plan and show the steps, touch nothing
//!       [--background]  never take the mouse, keyboard or foreground (accessibility actions only)
//!       [--show]        outline each target on screen just before acting on it
//!       [--takeover]    stop when you type or click yourself
//!   bj plan "intent" [--title T]                 dry run: print the program
//!   bj mcp                                       MCP server on stdio (confirmations via a native dialog)
//!   bj bench [ARGS]                              run the benchmark and write the report
//!   bj memory [list|clear]                       show or clear run memory
//!   bj listen [--mic NAME] [--model PATH] [--wake] [--cpu] [--speak]   hands-free voice (just talk; --wake: only "Bungee, ...")
//!   bj listen --mics                             list microphones
//!   bj listen --file SPEECH.wav [--dry]          transcribe a recording (and run it unless --dry)
//!   bj note "text" [--ask]                       show a reply (or a yes/no question) on the screen
//!   bj camera OUT.png                            take one photo with the webcam

use anyhow::{anyhow, bail, Result};
use bj_exec::{Executor, Options, Outcome};
use bj_platform::{Platform, WindowInfo};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

mod listen;
mod mcp;

fn main() {
    let _ = T_SUBMIT.set(Instant::now());
    // `bj` is usually run from Claude's own terminal: never act on the Claude app from here unless
    // asked to (BJ_EXCLUDE_PROCESSES= to allow it).
    if std::env::var_os("BJ_EXCLUDE_PROCESSES").is_none() {
        std::env::set_var("BJ_EXCLUDE_PROCESSES", if cfg!(target_os = "macos") { "Claude" } else { "Claude.exe" });
    }
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// When the intent was submitted: process start, for time-to-first-action.
static T_SUBMIT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Watchdog (review C8): a run that outlives its budget is stopped hard, whatever it is stuck on.
fn watchdog(budget: Duration) {
    std::thread::spawn(move || {
        // A task in stages may take twice the budget (see bj_exec PLAN_MAX_CALLS).
        std::thread::sleep(budget * 2 + Duration::from_secs(15));
        eprintln!("error: watchdog: the run exceeded its time budget; stopping the process");
        std::process::exit(3);
    });
}

fn repo_root() -> std::path::PathBuf {
    if let Ok(h) = std::env::var("BJ_HOME") {
        return h.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    for a in exe.ancestors() {
        if a.join("bench").join("suite").is_dir() {
            return a.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_default()
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        true
    } else {
        false
    }
}

fn opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn platform() -> Result<Box<dyn Platform>> {
    bj_platform::native()
}

fn pick_window(p: &mut dyn Platform, title: Option<&str>) -> Result<WindowInfo> {
    match title {
        Some(t) => {
            let tl = t.to_lowercase();
            p.windows()?.into_iter().find(|w| w.title.to_lowercase().contains(&tl))
                .ok_or_else(|| anyhow!("no window title contains {t:?}"))
        }
        None => p.target_window(),
    }
}

fn confirm_on_console() -> bj_exec::ConfirmFn {
    Box::new(|reason: &str| {
        eprint!("\n  CONFIRM: {reason}? [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
    })
}

const USAGE: &str = "bungeejump CLI

  bj \"open gmail in chrome\"     do it (simple commands run without the AI)
  bj parse \"…\"                  show how a command would be handled, do nothing
  bj listen [--wake] [--file X.wav] [--dry] [--mic NAME] [--cpu]   voice mode
  bj listen --mics                list microphones
  bj listen --mic-check [--mic N] check the microphone for lost sound (20 s)
  bj digest [--title T]           print what the AI sees on screen
  bj run PROGRAM.jsonl            run saved steps
  bj mcp                          MCP server (stdio)

  --dry-run  show the plan only    --guide  point, don't click    --yes  approve risky steps
  --background  never take mouse/keyboard    --title T  target window    --quiet";

fn real_main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let yes = flag(&mut args, "--yes");
    let quiet = flag(&mut args, "--quiet");
    let no_reflex = flag(&mut args, "--no-reflex");
    // Route the request exactly as the app does (series, app names, close), for tests.
    let as_app = flag(&mut args, "--app");
    let as_intent = opt(&mut args, "--intent");
    let title = opt(&mut args, "--title");
    let delay = opt(&mut args, "--delay").and_then(|d| d.parse::<u64>().ok());
    // Tests: treat the request as spoken, with these words marked unsure ("" for none).
    let spoken = opt(&mut args, "--spoken");
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        eprintln!("{USAGE}");
        return Ok(());
    }
    if matches!(args[0].as_str(), "-V" | "--version" | "version") {
        println!("bj {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args[0] == "parse" {
        // How a command would be handled, without doing anything.
        let intent = args[1..].join(" ");
        let mut p = platform()?;
        match bj_exec::reflex::parse(&intent) {
            Some(bj_exec::reflex::Reflex::Open(name)) => {
                let route = bj_exec::route_open(p.as_mut(), &name);
                println!("open {name:?} -> {route:?}");
            }
            Some(r) => println!("simple command (no AI): {r:?}"),
            None => println!("AI planner"),
        }
        return Ok(());
    }
    if let Some(ms) = delay {
        std::thread::sleep(Duration::from_millis(ms));
    }
    match args[0].as_str() {
        // Show what bungeejump draws on the screen to talk back (a check of the overlay).
        "note" => {
            let ask = args.iter().any(|a| a == "--ask");
            let text = args[1..].iter().filter(|a| *a != "--ask").cloned().collect::<Vec<_>>().join(" ");
            if ask {
                let (tx, rx) = std::sync::mpsc::channel();
                bj_platform::overlay::on_answer(Box::new(move |yes| {
                    let _ = tx.send(yes);
                }));
                bj_platform::overlay::ask(&text);
                match rx.recv_timeout(Duration::from_secs(20)) {
                    Ok(yes) => println!("answered: {}", if yes { "yes" } else { "no" }),
                    Err(_) => println!("no answer"),
                }
                bj_platform::overlay::note_hide();
                std::thread::sleep(Duration::from_millis(400));
            } else {
                let ms = bj_platform::overlay::read_ms(&text);
                bj_platform::overlay::note(&text, ms);
                std::thread::sleep(Duration::from_millis(ms + 500));
            }
            return Ok(());
        }
        // One photo from the webcam, to check the camera works.
        "camera" => {
            let out = args.get(1).ok_or_else(|| anyhow!("usage: bj camera OUT.png"))?;
            let t = Instant::now();
            let (png, w, h) = bj_platform::camera::photo(960)?;
            std::fs::write(out, &png)?;
            println!("{w}x{h}, {} kB, {} ms", png.len() / 1024, t.elapsed().as_millis());
            return Ok(());
        }
        "bench" => {
            let root = repo_root();
            let py = root.join("bench").join("planner").join(".venv").join("Scripts").join("python.exe");
            let py = if py.exists() { py } else { "python".into() };
            let st = std::process::Command::new(py)
                .arg(root.join("bench").join("bench.py"))
                .args(&args[1..])
                .env("BJ_HOME", &root)
                .status()?;
            std::process::exit(st.code().unwrap_or(1));
        }
        "memory" => {
            let mut m = bj_exec::memory::Memory::open();
            match args.get(1).map(String::as_str) {
                Some("clear") => {
                    m.clear()?;
                    eprintln!("run memory cleared");
                }
                _ => print!("{}", m.dump()),
            }
            return Ok(());
        }
        _ => {}
    }
    // Check the microphone alone: how much sound it really delivers (dropped packets garble
    // words). Nothing is transcribed or run.
    if args[0] == "listen" && flag(&mut args, "--mic-check") {
        let mic = opt(&mut args, "--mic");
        let (tx, rx) = std::sync::mpsc::channel();
        let mute = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lost = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (_stream, label) = bj_voice::open_mic(mic.as_deref(), tx, mute, lost)?;
        println!("listening to {label} for 20 s (nothing is recorded or sent)...");
        let t0 = std::time::Instant::now();
        let (mut n, mut peak) = (0usize, 0f32);
        while t0.elapsed() < std::time::Duration::from_secs(20) {
            if let Ok(c) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                n += c.len();
                peak = c.iter().fold(peak, |m, x| m.max(x.abs()));
            }
        }
        let real = n as f64 / t0.elapsed().as_secs_f64();
        println!("got {real:.0} samples/s of 16000 ({:.1}% lost), loudest {:.0} dBFS", (1.0 - real / 16000.0).max(0.0) * 100.0, 20.0 * peak.max(1e-9).log10());
        return Ok(());
    }
    if args[0] == "listen" && flag(&mut args, "--mics") {
        for m in bj_voice::input_devices() {
            println!("{m}");
        }
        return Ok(());
    }
    let mut p = platform()?;
    let mode = if flag(&mut args, "--guide") {
        bj_exec::Mode::Guide
    } else if flag(&mut args, "--dry-run") {
        bj_exec::Mode::DryRun
    } else {
        bj_exec::Mode::Act
    };
    let background = flag(&mut args, "--background");
    let show_targets = flag(&mut args, "--show");
    if flag(&mut args, "--takeover") {
        bj_platform::kill::set_takeover(true);
    }
    let opts = Options { yes, verbose: !quiet, mode, background, show_targets, ..Default::default() };
    if args[0] == "listen" {
        let la = listen::ListenArgs {
            model: opt(&mut args, "--model"),
            mic: opt(&mut args, "--mic").or_else(|| std::env::var("BJ_MIC").ok()),
            file: opt(&mut args, "--file"),
            dry: flag(&mut args, "--dry"),
            // Replies are drawn on the screen; reading them aloud too is opt-in.
            quiet_voice: {
                let _ = flag(&mut args, "--no-speak");
                !flag(&mut args, "--speak")
            },
            // Just talk by default; --wake requires "Bungee, ..." first (--always is the old spelling of the default).
            always: { let _ = flag(&mut args, "--always"); !flag(&mut args, "--wake") },
            cpu: flag(&mut args, "--cpu"),
        };
        return listen::run(p.as_mut(), la);
    }

    // An option this CLI does not know ("--verbose", a typo) is never a request: run as one, it
    // would go to the AI with whatever window is in front.
    if let Some(bad) = args.iter().find(|a| a.starts_with('-') && a.len() > 1 && !a.contains(' ') && *a != "--think") {
        bail!("unknown option {bad} (bj --help lists them)");
    }

    match args[0].as_str() {
        "mcp" => return mcp::serve(p.as_mut()),
        "digest" => {
            let w = pick_window(p.as_mut(), title.as_deref())?;
            let t0 = Instant::now();
            let snap = p.snapshot(&w)?;
            let others: Vec<WindowInfo> = p.windows()?.into_iter().filter(|o| o.handle != w.handle).collect();
            let d = bj_world::render(&snap, &others);
            println!("{}", d.text);
            eprintln!("[{} nodes -> {} lines, snapshot {:.1} ms, total {:.1} ms]",
                snap.nodes.len(), d.ids.len(), snap.took.as_secs_f64() * 1e3, t0.elapsed().as_secs_f64() * 1e3);
        }
        "run" => {
            let path = args.get(1).ok_or_else(|| anyhow!("bj run PROGRAM.jsonl"))?;
            let text = std::fs::read_to_string(path)?;
            let w = pick_window(p.as_mut(), title.as_deref())?;
            p.activate(&w)?;
            let mut ex = Executor::new(p.as_mut(), opts, confirm_on_console());
            if let Some(i) = &as_intent {
                ex.set_intent(i);
            }
            ex.observe(&w)?;
            let t0 = Instant::now();
            let fin = ex.run_lines(text.lines().map(String::from))?;
            eprintln!("[program finished in {:.0} ms, final: {fin:?}]", t0.elapsed().as_secs_f64() * 1e3);
            if let Some(path) = &ex.trace.path {
                eprintln!("[trace {}]", path.display());
            }
        }
        "plan" => {
            // Dry run: print the program the planner would execute; nothing is performed.
            let intent = args[1..].join(" ");
            let w = pick_window(p.as_mut(), title.as_deref())?;
            let mut ex = Executor::new(p.as_mut(), opts, confirm_on_console());
            let screen = ex.observe(&w)?;
            let planner = bj_brain::planner_from_env()?;
            let req = bj_brain::PlanRequest { intent, progress: vec![], screen, memory: vec![], think: flag(&mut args, "--think"), image: None, ..Default::default() };
            let (tx, rx) = std::sync::mpsc::channel();
            planner.plan(&req, tx);
            for ev in rx {
                match ev {
                    bj_brain::PlanEvent::Line(l) => println!("{l}"),
                    bj_brain::PlanEvent::Finished(s) => eprintln!(
                        "[first line {:.0} ms, total {:.0} ms, in {} + cache_read {} + cache_write {}, out {}]",
                        s.first_line.unwrap_or_default().as_secs_f64() * 1e3, s.total.as_secs_f64() * 1e3,
                        s.input_tokens, s.cache_read, s.cache_write, s.output_tokens),
                    bj_brain::PlanEvent::Failed(e) => bail!("planner failed: {e}"),
                }
            }
        }
        // Tests: several requests in one process (" ;; " between them), as the app runs them one
        // after another; "undo" and "open it again" need the earlier ones.
        _ if as_app && args.join(" ").contains(" ;; ") => {
            let all = args.join(" ");
            watchdog(opts.max_time);
            let planner = bj_brain::planner_from_env().ok();
            for (k, intent) in all.split(" ;; ").enumerate() {
                let t0 = std::time::Instant::now();
                let (out, route) = bj_exec::run_command(p.as_mut(), intent.trim(), t0, planner.clone(), confirm_on_console(), None, opts.clone())?;
                eprintln!("[{k}] {} -> {out:?} ({route}, {:.0} ms)", intent.trim(), t0.elapsed().as_secs_f64() * 1e3);
                std::thread::sleep(std::time::Duration::from_millis(700));
            }
        }
        _ if as_app => {
            let intent = args.join(" ");
            if let Some(w) = &spoken {
                bj_exec::mark_spoken(&intent, &w.split_whitespace().map(String::from).collect::<Vec<_>>());
            }
            watchdog(opts.max_time);
            let start = match title.as_deref() {
                Some(t) => Some(pick_window(p.as_mut(), Some(t))?),
                None => None,
            };
            let planner = bj_brain::planner_from_env().ok();
            let t_submit = *T_SUBMIT.get().unwrap();
            // Tests: press Stop this long after the start, as the app's Stop button does.
            if let Some(ms) = std::env::var("BJ_TEST_STOP_AFTER_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    eprintln!("[test: stop pressed at {:.0} ms]", t_submit.elapsed().as_secs_f64() * 1e3);
                    bj_platform::kill::request();
                });
            }
            let (out, route) = bj_exec::run_command(p.as_mut(), &intent, t_submit, planner, confirm_on_console(), start, opts)?;
            let ms = t_submit.elapsed().as_secs_f64() * 1e3;
            if let Some(path) = bj_exec::last_trace() {
                eprintln!("[trace {}]", path.display());
            }
            match out {
                Outcome::Done => eprintln!("DONE in {ms:.0} ms (route {route})"),
                Outcome::Asked(q) => eprintln!("QUESTION ({route}): {q}"),
                Outcome::Failed(r) => bail!("FAILED after {ms:.0} ms ({route}): {r}"),
                Outcome::Killed => bail!("KILLED by user after {ms:.0} ms"),
            }
        }
        _ => {
            let intent = args.join(" ");
            watchdog(opts.max_time);
            if !no_reflex {
                if let Some(r) = bj_exec::reflex::parse(&intent) {
                    let start = match title.as_deref() {
                        Some(t) => Some(pick_window(p.as_mut(), Some(t))?),
                        None => None,
                    };
                    let t_submit = *T_SUBMIT.get().unwrap();
                    let mut ex = Executor::new(p.as_mut(), opts.clone(), confirm_on_console());
                    let out = ex.run_reflex(&r, &intent, start, t_submit)?;
                    let ms = t_submit.elapsed().as_secs_f64() * 1e3;
                    let has_key = std::env::var("ANTHROPIC_API_KEY").is_ok_and(|k| !k.is_empty());
                    if bj_exec::needs_ai(&out) && has_key {
                        eprintln!("[reflex could not place it; asking the planner]");
                    } else {
                        let out = bj_exec::clean_need_ai(out);
                        if let Some(path) = &ex.trace.path {
                            eprintln!("[trace {}]", path.display());
                        }
                        return match out {
                            Outcome::Done => {
                                eprintln!("DONE in {ms:.0} ms (reflex, no model call)");
                                Ok(())
                            }
                            Outcome::Killed => bail!("KILLED by user"),
                            Outcome::Failed(r) | Outcome::Asked(r) => bail!("FAILED after {ms:.0} ms: {r}"),
                        };
                    }
                }
            }
            let planner = bj_brain::planner_from_env()?;
            let warm = planner.clone();
            std::thread::spawn(move || warm.warm());
            let start = match title.as_deref() {
                Some(t) => Some(pick_window(p.as_mut(), Some(t))?),
                None => None,
            };
            let mut ex = Executor::new(p.as_mut(), opts, confirm_on_console());
            ex.t_submit = *T_SUBMIT.get().unwrap();
            let t0 = Instant::now();
            let out = ex.run_intent(planner, &intent, start)?;
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            if let Some(path) = &ex.trace.path {
                eprintln!("[trace {}]", path.display());
            }
            match out {
                Outcome::Done => eprintln!("DONE in {ms:.0} ms"),
                Outcome::Asked(q) => eprintln!("QUESTION: {q}"),
                Outcome::Failed(r) => bail!("FAILED after {ms:.0} ms: {r}"),
                Outcome::Killed => bail!("KILLED by user"),
            }
        }
    }
    Ok(())
}
