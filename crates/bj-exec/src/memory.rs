//! Run memory: what worked before, per app (M5 exact-match cache, plus planner hints).
//!
//! Stored locally as JSONL in `%LOCALAPPDATA%\bungeejump\memory.jsonl` (override with
//! `BJ_MEMORY_DIR`; disable with `BJ_MEMORY=off`). Records:
//! - `program`: the steps of a verified successful run, with digest ids replaced by selectors so
//!   they survive a new SCREEN. Runs that asked for confirmation are never stored.
//! - `avoid`: an element that opened something unreadable, so the planner is told not to use it.
//!
//! Replay always goes through the executor, its gates and expectations; a failed replay falls
//! back to the planner. Hints sent to the planner mask typed text.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;

pub struct Memory {
    path: Option<PathBuf>,
    records: Vec<Value>,
}

const STOP: &[&str] = &[
    "a", "an", "the", "in", "on", "of", "to", "and", "it", "as", "here", "this", "that", "with", "for", "into", "my",
    "please", "then",
];

/// Writing requests ("draft an email", "reply to …"): their text differs every time, so a stored
/// program must never be replayed for them.
pub fn is_writing(intent: &str) -> bool {
    const VERBS: &[&str] = &["draft", "write", "compose", "reply", "respond", "email", "e-mail", "message", "text", "dictate"];
    let n = normalize(intent);
    n.split(|c: char| !c.is_alphanumeric() && c != '-').take(4).any(|w| VERBS.contains(&w))
}

pub fn normalize(intent: &str) -> String {
    intent.trim().trim_end_matches(['.', '!']).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn words(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOP.contains(w))
        .map(String::from)
        .collect()
}

impl Memory {
    pub fn open() -> Memory {
        if std::env::var("BJ_MEMORY").map(|v| v == "off" || v == "0").unwrap_or(false) {
            return Memory { path: None, records: vec![] };
        }
        let dir = std::env::var("BJ_MEMORY_DIR").map(PathBuf::from).unwrap_or_else(|_| {
            bj_platform::data_dir()
        });
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("memory.jsonl");
        let records = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        Memory { path: Some(path), records }
    }

    pub fn clear(&mut self) -> anyhow::Result<()> {
        if let Some(p) = &self.path {
            if p.exists() {
                std::fs::remove_file(p)?;
            }
        }
        self.records.clear();
        Ok(())
    }

    pub fn dump(&self) -> String {
        let mut out = String::new();
        for r in &self.records {
            match r["kind"].as_str() {
                Some("program") => out.push_str(&format!(
                    "program  {:<18} \"{}\"  ({} steps)\n",
                    r["app"].as_str().unwrap_or(""),
                    r["intent"].as_str().unwrap_or(""),
                    r["steps"].as_array().map(|a| a.len()).unwrap_or(0)
                )),
                Some("avoid") => out.push_str(&format!("avoid    {:<18} {}\n", r["app"].as_str().unwrap_or(""), r["note"].as_str().unwrap_or(""))),
                _ => {}
            }
        }
        if let Some(p) = &self.path {
            out.push_str(&format!("({} records in {})\n", self.records.len(), p.display()));
        }
        out
    }

    pub fn enabled(&self) -> bool {
        self.path.is_some()
    }

    fn append(&mut self, rec: Value) {
        let Some(p) = &self.path else { return };
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{rec}");
        }
        self.records.push(rec);
    }

    /// Latest stored program for exactly this intent in this app.
    pub fn exact(&self, app: &str, intent: &str) -> Option<&Value> {
        if is_writing(intent) {
            return None;
        }
        let n = normalize(intent);
        self.records.iter().rev().find(|r| {
            r["kind"] == "program" && r["app"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(app)) && r["norm"] == n.as_str()
        })
    }

    pub fn forget_exact(&mut self, app: &str, intent: &str) {
        let rec = json!({ "kind": "forget", "app": app, "norm": normalize(intent) });
        // A forget marker hides earlier programs for this key.
        let n = normalize(intent);
        self.records.retain(|r| !(r["kind"] == "program" && r["app"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(app)) && r["norm"] == n.as_str()));
        self.append(rec);
    }

    pub fn save_program(&mut self, app: &str, intent: &str, steps: Vec<Value>, done: Value) {
        if steps.is_empty() || is_writing(intent) {
            return;
        }
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.append(json!({ "kind": "program", "app": app, "intent": intent, "norm": normalize(intent), "steps": steps, "done": done, "ts": ts }));
    }

    pub fn save_avoid(&mut self, app: &str, note: &str) {
        let exists = self.records.iter().any(|r| r["kind"] == "avoid" && r["app"] == app && r["note"] == note);
        if !exists {
            self.append(json!({ "kind": "avoid", "app": app, "note": note }));
        }
    }

    /// Up to three similar past programs and all avoid notes for this app, as prompt lines.
    pub fn hints(&self, app: &str, intent: &str) -> Vec<String> {
        let want = words(intent);
        let mut scored: Vec<(f64, &Value)> = self
            .records
            .iter()
            .filter(|r| r["kind"] == "program" && r["app"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(app)))
            .filter_map(|r| {
                let have = words(r["intent"].as_str().unwrap_or(""));
                let inter = want.intersection(&have).count() as f64;
                let union = want.union(&have).count().max(1) as f64;
                let j = inter / union;
                (j >= 0.2).then_some((j, r))
            })
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let mut out = vec![];
        let mut seen = HashSet::new();
        for (_, r) in scored {
            if !seen.insert(r["norm"].as_str().unwrap_or("").to_string()) {
                continue;
            }
            let steps: Vec<String> = r["steps"].as_array().map(|a| a.iter().map(|s| mask(s).to_string()).collect()).unwrap_or_default();
            out.push(format!("worked before for \"{}\": {}", r["intent"].as_str().unwrap_or(""), steps.join(" ")));
            if out.len() == 3 {
                break;
            }
        }
        for r in self.records.iter().filter(|r| r["kind"] == "avoid" && r["app"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(app))) {
            out.push(format!("avoid: {}", r["note"].as_str().unwrap_or("")));
        }
        out
    }
}

/// Hide user text in a step before it goes into a prompt.
fn mask(step: &Value) -> Value {
    let mut s = step.clone();
    if let Some(o) = s.as_object_mut() {
        for k in ["text"] {
            if o.contains_key(k) {
                o.insert(k.into(), json!("<TEXT>"));
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writing_requests_are_never_replayed() {
        assert!(is_writing("draft an email"));
        assert!(is_writing("Write a message to Ravi"));
        assert!(is_writing("reply to this"));
        assert!(!is_writing("open gmail in chrome"));
        assert!(!is_writing("set volume to 30"));
    }
    #[test]
    fn normalize_and_mask() {
        assert_eq!(normalize("  Create a new folder  named reports. "), "create a new folder named reports");
        assert_eq!(mask(&json!({"do":"type","text":"secret"}))["text"], "<TEXT>");
        let w = words("Create a new folder named reports here");
        assert!(w.contains("folder") && !w.contains("a"));
    }
}
