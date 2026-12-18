//! The running memory of this session: the last few requests, what was done for each, where,
//! and how it ended. The planner reads it so a short follow-up ("align that to the top", "make
//! it bigger", "it still hasn't moved") is understood without saying everything again.
//!
//! In memory only: it lasts while bungeejump runs and forgets entries after 20 minutes.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Entry {
    at: Instant,
    intent: String,
    window: String,
    did: Vec<String>,
    outcome: String,
}

static LOG: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

const KEEP: usize = 6;
const MAX_AGE: Duration = Duration::from_secs(20 * 60);

/// Note a finished request.
pub fn record(intent: &str, window: Option<&str>, did: &[String], outcome: &str) {
    let intent = intent.lines().next().unwrap_or("").trim().to_string();
    if intent.is_empty() {
        return;
    }
    // The last steps matter most for "that": keep the end of a long run.
    let did: Vec<String> = did.iter().rev().take(8).rev().map(|d| cut(d, 110)).collect();
    let mut log = LOG.lock().unwrap();
    log.push_back(Entry { at: Instant::now(), intent: cut(&intent, 160), window: cut(window.unwrap_or(""), 80), did, outcome: cut(outcome, 140) });
    while log.len() > KEEP {
        log.pop_front();
    }
}

/// The recent requests, oldest first, one line each, for the planner.
pub fn lines() -> Vec<String> {
    let mut log = LOG.lock().unwrap();
    log.retain(|e| e.at.elapsed() < MAX_AGE);
    log.iter()
        .map(|e| {
            let ago = e.at.elapsed().as_secs();
            let when = if ago < 60 { format!("{ago} s ago") } else { format!("{} min ago", ago / 60) };
            let did = if e.did.is_empty() { "nothing on screen".to_string() } else { e.did.join("; ") };
            let win = if e.window.is_empty() { String::new() } else { format!(" in “{}”", e.window) };
            format!("{when}: “{}”{win} -> did: {did} -> {}", e.intent, e.outcome)
        })
        .collect()
}

/// The last `n` requests (oldest first), as said, within 10 minutes.
pub fn intents(n: usize) -> Vec<String> {
    let log = LOG.lock().unwrap();
    let v: Vec<String> = log.iter().rev().filter(|e| e.at.elapsed() < Duration::from_secs(600)).take(n).map(|e| e.intent.clone()).collect();
    v.into_iter().rev().collect()
}

/// The last request, if it ended within `within` (its intent).
pub fn last_within(within: Duration) -> Option<String> {
    LOG.lock().unwrap().back().filter(|e| e.at.elapsed() < within).map(|e| e.intent.clone())
}

pub fn clear() {
    LOG.lock().unwrap().clear();
}

fn cut(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() > n {
        s.chars().take(n - 1).chain(['…']).collect()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_few() {
        clear();
        for i in 0..8 {
            record(&format!("request {i}"), Some("Figma"), &["click “Frame 4”".into()], "done");
        }
        let l = lines();
        assert_eq!(l.len(), KEEP);
        assert!(l[0].contains("request 2") && l[5].contains("request 7"));
        assert!(l[5].contains("in “Figma”") && l[5].contains("did: click “Frame 4”") && l[5].ends_with("done"));
        assert_eq!(last_within(Duration::from_secs(5)).as_deref(), Some("request 7"));
        clear();
    }
}
