//! `bj mcp`: a Model Context Protocol server on stdio (JSON-RPC 2.0, one message per line).
//!
//! Every action goes through the same executor and Safety Gate as the CLI (review C11). The
//! calling agent cannot approve a gated step: confirmations are shown to the person at the
//! computer in a native Yes/No dialog, and "--yes" does not exist here. Esc stops a run.

use anyhow::Result;
use bj_brain::Planner;
use bj_exec::{Executor, Options, Outcome};
use bj_platform::Platform;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::Arc;

const PROTOCOL: &str = "2025-06-18";

fn tools() -> Value {
    json!([
        {
            "name": "bj_do",
            "description": "Carry out a task in a Windows desktop app by operating its UI (reading the accessibility tree, clicking, typing). Simple commands (open an app, a Settings page, volume, media, window size) run without a model call. Risky steps (send, delete, pay, writing into an existing document, anything instruction-like text on screen asked for) are shown to the user in a confirmation dialog; the user can also press Esc to stop. Returns the outcome.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "intent": { "type": "string", "description": "What to do, in plain words, e.g. \"In Calculator, compute 12*34\"." },
                    "window_title": { "type": "string", "description": "Optional: part of the title of the window to start from." }
                },
                "required": ["intent"]
            }
        },
        {
            "name": "bj_screen",
            "description": "Return the Screen Digest of a window: its accessibility elements as text, with personal data (e-mail addresses, token-like strings, document text) redacted.",
            "inputSchema": {
                "type": "object",
                "properties": { "window_title": { "type": "string", "description": "Part of the window title; default: the foreground window." } }
            }
        },
        {
            "name": "bj_windows",
            "description": "List the titles and processes of the open top-level windows.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

#[cfg(windows)]
fn confirm_dialog() -> bj_exec::ConfirmFn {
    Box::new(|reason: &str| {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let text = HSTRING::from(format!(
            "An AI agent connected to bungeejump wants to:\n\n{reason}\n\nAllow this step?"
        ));
        let r = unsafe {
            MessageBoxW(
                None,
                &text,
                &HSTRING::from("bungeejump: confirm"),
                MB_YESNO | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND | MB_DEFBUTTON2,
            )
        };
        r == IDYES
    })
}

#[cfg(target_os = "macos")]
fn confirm_dialog() -> bj_exec::ConfirmFn {
    Box::new(|reason: &str| {
        // A modal dialog from System Events, so it shows in front of every app; "No" is the default
        // and the answer is "no" if the dialog cannot be shown or times out.
        let text = format!("An AI agent connected to bungeejump wants to:\n\n{reason}\n\nAllow this step?");
        // AppleScript string: escape backslashes and quotes; line breaks become `return`.
        let quoted = text.replace('\r', "").replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\" & return & \"");
        let script = format!(
            "tell application \"System Events\" to display dialog \"{quoted}\" with title \"bungeejump: confirm\" buttons {{\"No\", \"Yes\"}} default button \"No\" cancel button \"No\" with icon caution giving up after 120"
        );
        std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .output()
            .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("button returned:Yes"))
            .unwrap_or(false)
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn confirm_dialog() -> bj_exec::ConfirmFn {
    Box::new(|_| false)
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn find_window(p: &mut dyn Platform, title: Option<&str>) -> Result<bj_platform::WindowInfo> {
    match title {
        Some(t) => {
            let tl = t.to_lowercase();
            p.windows()?
                .into_iter()
                .find(|w| w.title.to_lowercase().contains(&tl))
                .ok_or_else(|| anyhow::anyhow!("no window title contains {t:?}"))
        }
        None => p.target_window(),
    }
}

fn call_tool(p: &mut dyn Platform, planner: &mut Option<Arc<dyn Planner>>, name: &str, args: &Value) -> Value {
    let title = args["window_title"].as_str().filter(|s| !s.is_empty());
    let r: Result<Value> = (|| match name {
        "bj_windows" => {
            let list: Vec<String> = p.windows()?.iter().map(|w| format!("{} ({})", w.title, w.process)).collect();
            Ok(text_result(list.join("\n"), false))
        }
        "bj_screen" => {
            let w = find_window(p, title)?;
            let snap = p.snapshot(&w)?;
            let others: Vec<_> = p.windows()?.into_iter().filter(|o| o.handle != w.handle).collect();
            Ok(text_result(bj_world::render(&snap, &others).text, false))
        }
        "bj_do" => {
            let intent = args["intent"].as_str().unwrap_or("").trim().to_string();
            if intent.is_empty() {
                return Ok(text_result("intent is required".into(), true));
            }
            let start = match title {
                Some(_) => Some(find_window(p, title)?),
                None => None,
            };
            // Never auto-approve here: the agent calling us is not the user.
            let opts = Options { yes: false, verbose: false, ..Default::default() };
            let t0 = std::time::Instant::now();
            let mut ex = Executor::new(p, opts, confirm_dialog());
            let reflexed = match bj_exec::reflex::parse(&intent) {
                Some(rf) => Some(ex.run_reflex(&rf, &intent, start.clone(), t0)?),
                None => None,
            };
            let out = if let Some(o) = reflexed.filter(|o| !bj_exec::needs_ai(o)) {
                o
            } else {
                if planner.is_none() {
                    *planner = Some(bj_brain::planner_from_env()?);
                }
                ex.run_intent(planner.clone().unwrap(), &intent, start)?
            };
            let ms = t0.elapsed().as_millis();
            let trace = ex.trace.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            Ok(match out {
                Outcome::Done => text_result(format!("DONE in {ms} ms. Trace: {trace}"), false),
                Outcome::Asked(q) => text_result(format!("The task needs an answer first: {q}"), false),
                Outcome::Failed(r) => text_result(format!("FAILED after {ms} ms: {r}. Trace: {trace}"), true),
                Outcome::Killed => text_result("STOPPED: the user pressed Esc.".into(), true),
            })
        }
        other => Ok(text_result(format!("unknown tool {other}"), true)),
    })();
    r.unwrap_or_else(|e| text_result(format!("error: {e:#}"), true))
}

pub fn serve(p: &mut dyn Platform) -> Result<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut planner: Option<Arc<dyn Planner>> = None;
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } });
                writeln!(out, "{err}")?;
                out.flush()?;
                continue;
            }
        };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let result: Option<Result<Value, (i64, String)>> = match method {
            "initialize" => {
                let v = msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL).to_string();
                Some(Ok(json!({
                    "protocolVersion": v,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "bungeejump", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Operates Windows desktop apps through their accessibility tree. Risky steps are confirmed by the user in a dialog; the user can press Esc to stop."
                })))
            }
            "ping" => Some(Ok(json!({}))),
            "tools/list" => Some(Ok(json!({ "tools": tools() }))),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                let args = msg["params"]["arguments"].clone();
                Some(Ok(call_tool(p, &mut planner, &name, &args)))
            }
            m if m.starts_with("notifications/") => None,
            _ => Some(Err((-32601, format!("method not found: {method}")))),
        };
        if let (Some(id), Some(r)) = (id, result) {
            let resp = match r {
                Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }),
            };
            writeln!(out, "{resp}")?;
            out.flush()?;
        }
    }
    Ok(())
}
