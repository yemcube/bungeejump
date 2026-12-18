//! What the last requests changed, and how to put it back: "undo", "open it again", "redo",
//! "do it again". Each finished request leaves an entry with the ways back from what it did
//! (a closed window can be opened again, a new tab closed, a minimized window restored).
//! Requests whose effects are not tracked here (typing, clicks the AI planned) leave an entry
//! with no ways back: undoing one asks the planner to reverse its steps.
//!
//! In memory only, like the running memory: the last few requests of this session.

use bj_platform::WindowInfo;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One way back from something a request did.
#[derive(Debug, Clone)]
pub enum Back {
    /// A window was closed: open the app again (a browser: reopen its last closed window).
    Reopen { process: String, title: String },
    /// A tab was closed in this browser window.
    ReopenTab { window: WindowInfo },
    /// A tab was opened in this browser window.
    CloseTab { window: WindowInfo },
    /// Keys that reverse the change ("alt+right" after going back).
    Keys { window: WindowInfo, keys: String, times: u32 },
    /// The window was minimized or maximized.
    Restore { window: WindowInfo },
    /// This window was opened by the request.
    CloseWindow { window: WindowInfo },
    /// The volume before the request.
    Volume { level: f32, muted: bool },
}

impl Back {
    /// Whether this puts back something that was closed or hidden ("open it again").
    pub fn reopens(&self) -> bool {
        matches!(self, Back::Reopen { .. } | Back::ReopenTab { .. } | Back::Restore { .. })
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub intent: String,
    pub backs: Vec<Back>,
    /// What was done (for the planner when there is no way back here).
    pub did: Vec<String>,
    pub route: String,
    pub at: Instant,
}

struct State {
    done: Vec<Entry>,
    /// Undone requests, newest last: "redo" runs the last one again.
    undone: Vec<(String, Instant)>,
}

static STATE: Mutex<State> = Mutex::new(State { done: Vec::new(), undone: Vec::new() });

const KEEP: usize = 8;
/// "Undo" refers to a request of ours only this soon after it; later it means the app's own undo.
pub const UNDO_WINDOW: Duration = Duration::from_secs(5 * 60);
const REOPEN_WINDOW: Duration = Duration::from_secs(30 * 60);

/// Note a finished request and the ways back from what it did. A new request (not an undo or
/// redo) forgets what was undone: there is nothing to redo after it.
pub fn record(intent: &str, route: &str, did: &[String], backs: Vec<Back>) {
    let intent = intent.lines().next().unwrap_or("").trim().to_string();
    if intent.is_empty() {
        return;
    }
    let mut s = STATE.lock().unwrap();
    s.undone.clear();
    s.done.push(Entry { intent, backs, did: did.iter().rev().take(10).rev().cloned().collect(), route: route.to_string(), at: Instant::now() });
    while s.done.len() > KEEP {
        s.done.remove(0);
    }
}

/// The newest request still to undo (within [`UNDO_WINDOW`]); taken off the list and remembered
/// for "redo".
pub fn take_last() -> Option<Entry> {
    let mut s = STATE.lock().unwrap();
    let e = s.done.last().filter(|e| e.at.elapsed() < UNDO_WINDOW).cloned()?;
    s.done.pop();
    s.undone.push((e.intent.clone(), Instant::now()));
    Some(e)
}

/// The newest request that closed or hid something (within 30 minutes), with only those ways
/// back. The request stays on the list without them.
pub fn take_reopen() -> Option<Entry> {
    let mut s = STATE.lock().unwrap();
    let i = s.done.iter().rposition(|e| e.at.elapsed() < REOPEN_WINDOW && e.backs.iter().any(Back::reopens))?;
    let e = &mut s.done[i];
    let backs: Vec<Back> = e.backs.iter().filter(|b| b.reopens()).cloned().collect();
    e.backs.retain(|b| !b.reopens());
    Some(Entry { backs, ..e.clone() })
}

/// The last undone request, for "redo".
pub fn take_redo() -> Option<String> {
    let mut s = STATE.lock().unwrap();
    let (i, _) = s.undone.last().filter(|(_, at)| at.elapsed() < UNDO_WINDOW).cloned()?;
    s.undone.pop();
    Some(i)
}

/// The last request, for "do it again".
pub fn last_intent() -> Option<String> {
    STATE.lock().unwrap().done.last().filter(|e| e.at.elapsed() < UNDO_WINDOW).map(|e| e.intent.clone())
}

pub fn clear() {
    let mut s = STATE.lock().unwrap();
    s.done.clear();
    s.undone.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str) -> WindowInfo {
        WindowInfo { handle: 7, pid: 1, title: t.into(), class: String::new(), process: "chrome.exe".into() }
    }

    #[test]
    fn undo_reopen_redo() {
        clear();
        record("close it", "simple", &[], vec![Back::Reopen { process: "Figma.exe".into(), title: "Design".into() }]);
        record("new tab", "simple", &[], vec![Back::CloseTab { window: w("New Tab - Google Chrome") }]);
        record("type hello", "ai", &["type “hello”".into()], vec![]);
        // "open it again" finds the close two requests back, and leaves the others.
        let r = take_reopen().unwrap();
        assert_eq!(r.intent, "close it");
        assert!(matches!(r.backs[..], [Back::Reopen { .. }]));
        assert!(take_reopen().is_none());
        // "undo" twice: the typing (no ways back: the planner reverses it), then the new tab.
        let a = take_last().unwrap();
        assert_eq!((a.intent.as_str(), a.backs.len()), ("type hello", 0));
        let b = take_last().unwrap();
        assert!(matches!(b.backs[..], [Back::CloseTab { .. }]));
        // "redo": the last undone first.
        assert_eq!(take_redo().as_deref(), Some("new tab"));
        assert_eq!(take_redo().as_deref(), Some("type hello"));
        assert_eq!(take_redo(), None);
        // A new request forgets what was undone.
        take_last();
        record("open paint", "simple", &[], vec![]);
        assert_eq!(take_redo(), None);
        assert_eq!(last_intent().as_deref(), Some("open paint"));
        clear();
    }
}
