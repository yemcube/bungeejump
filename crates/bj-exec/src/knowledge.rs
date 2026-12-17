//! What bungeejump knows about the user: facts they told it ("my brand is Acme") and lessons
//! from their corrections ("that's wrong" + what went wrong). Kept on this PC only, in
//! `knowledge.jsonl` in the data folder (`BJ_MEMORY_DIR` overrides it, `BJ_MEMORY=off` disables
//! it). The planner gets the facts and lessons that matter for each request.

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// "fact" or "lesson".
    pub kind: String,
    pub text: String,
    /// For a lesson: the request it corrects.
    pub intent: String,
    pub ts: u64,
}

pub struct Knowledge {
    path: Option<PathBuf>,
    pub entries: Vec<Entry>,
}

/// Facts sent with every request while there are at most this many; past that, the most relevant.
const ALL_FACTS: usize = 20;
const MAX_LESSONS: usize = 4;

const STOP: &[&str] = &[
    "a", "an", "the", "in", "on", "of", "to", "and", "it", "is", "are", "as", "this", "that", "with", "for", "my", "me", "i",
    "user", "user's", "users", "please", "then", "open", "go", "do", "can", "you", "your",
];

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|w| w.trim_matches('\'').trim_end_matches("'s").to_string())
        .filter(|w| w.len() > 1 && !STOP.contains(&w.as_str()))
        .collect()
}

fn overlap(a: &str, b: &str) -> usize {
    let wb = words(b);
    words(a).iter().filter(|w| wb.contains(w)).count()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Put a spoken fact in the third person, so it reads well to the planner:
/// "my brand is Acme" -> "The user's brand is Acme"; "I live in Hyderabad" -> "The user lives in Hyderabad".
pub fn as_fact(spoken: &str) -> String {
    let t = spoken.trim().trim_end_matches(['.', '!']).trim();
    let t = t.strip_prefix("that ").unwrap_or(t);
    let lower = t.to_lowercase();
    let mut out = if let Some(r) = lower.strip_prefix("my ") {
        format!("The user's {}", &t[t.len() - r.len()..])
    } else if let Some(r) = lower.strip_prefix("i am ").or_else(|| lower.strip_prefix("i'm ")) {
        format!("The user is {}", &t[t.len() - r.len()..])
    } else if let Some(r) = lower.strip_prefix("i ") {
        let rest = &t[t.len() - r.len()..];
        let (verb, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        let v = verb.to_lowercase();
        let v3 = match v.as_str() {
            "have" => "has".to_string(),
            "do" => "does".to_string(),
            "go" => "goes".to_string(),
            v if v.ends_with('s') || v.ends_with("sh") || v.ends_with("ch") => format!("{v}es"),
            v if v.ends_with('y') && !v.ends_with("ay") && !v.ends_with("ey") && !v.ends_with("oy") => format!("{}ies", &v[..v.len() - 1]),
            v => format!("{v}s"),
        };
        format!("The user {v3} {tail}").trim_end().to_string()
    } else {
        let mut c = t.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    };
    out = out.replace(" my ", " the user's ").replace(" me ", " the user ");
    out
}

impl Knowledge {
    pub fn open() -> Knowledge {
        if std::env::var("BJ_MEMORY").map(|v| v == "off" || v == "0").unwrap_or(false) {
            return Knowledge { path: None, entries: vec![] };
        }
        let dir = std::env::var("BJ_MEMORY_DIR").map(PathBuf::from).unwrap_or_else(|_| bj_platform::data_dir());
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("knowledge.jsonl");
        let mut k = Knowledge { path: Some(path), entries: vec![] };
        k.reload();
        k
    }

    /// An in-memory store for tests.
    pub fn empty() -> Knowledge {
        Knowledge { path: None, entries: vec![] }
    }

    pub fn reload(&mut self) {
        let Some(path) = &self.path else { return };
        self.entries = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| {
                Some(Entry {
                    kind: v["kind"].as_str().unwrap_or("fact").to_string(),
                    text: v["text"].as_str()?.to_string(),
                    intent: v["intent"].as_str().unwrap_or("").to_string(),
                    ts: v["ts"].as_u64().unwrap_or(0),
                })
            })
            .collect();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let tmp = path.with_extension("jsonl.tmp");
        let ok = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            for e in &self.entries {
                writeln!(f, "{}", json!({ "kind": e.kind, "text": e.text, "intent": e.intent, "ts": e.ts }))?;
            }
            Ok(())
        })();
        if ok.is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    pub fn facts(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.kind == "fact")
    }

    /// Keep a fact. A fact about the same thing replaces the old one ("The user's brand is X"
    /// after "The user's brand is Y"). Returns false for an empty or unsafe one.
    pub fn add_fact(&mut self, text: &str) -> bool {
        let text = text.trim().trim_end_matches('.').trim().to_string();
        if text.len() < 4 || text.len() > 300 || looks_secret(&text) {
            return false;
        }
        let key = subject(&text);
        self.entries.retain(|e| !(e.kind == "fact" && (e.text.eq_ignore_ascii_case(&text) || (!key.is_empty() && subject(&e.text) == key))));
        self.entries.push(Entry { kind: "fact".into(), text, intent: String::new(), ts: now() });
        self.save();
        true
    }

    /// Learn from a correction: what went wrong with this request.
    pub fn add_lesson(&mut self, intent: &str, note: &str) {
        let note = note.trim();
        if note.is_empty() || looks_secret(note) {
            return;
        }
        let intent = intent.lines().next().unwrap_or(intent).trim().to_string();
        self.entries.push(Entry { kind: "lesson".into(), text: note.to_string(), intent, ts: now() });
        // Keep the newest 200 lessons.
        let lessons = self.entries.iter().filter(|e| e.kind == "lesson").count();
        if lessons > 200 {
            if let Some(i) = self.entries.iter().position(|e| e.kind == "lesson") {
                self.entries.remove(i);
            }
        }
        self.save();
    }

    /// Forget the entries that match these words ("forget my brand"). Returns how many.
    pub fn forget(&mut self, what: &str) -> usize {
        let w = words(what);
        if w.is_empty() {
            return 0;
        }
        let before = self.entries.len();
        self.entries.retain(|e| {
            let ew = words(&format!("{} {}", e.text, e.intent));
            !w.iter().all(|x| ew.contains(x))
        });
        let n = before - self.entries.len();
        if n > 0 {
            self.save();
        }
        n
    }

    pub fn remove(&mut self, text: &str) {
        self.entries.retain(|e| e.text != text);
        self.save();
    }

    /// The facts for this request: all of them while there are few, else the most relevant and
    /// the newest.
    pub fn facts_for(&self, intent: &str) -> Vec<String> {
        let mut f: Vec<&Entry> = self.facts().collect();
        if f.len() > ALL_FACTS {
            f.sort_by_key(|e| (std::cmp::Reverse(overlap(intent, &e.text)), std::cmp::Reverse(e.ts)));
            f.truncate(ALL_FACTS);
        }
        f.iter().map(|e| e.text.clone()).collect()
    }

    /// The facts this request is about (they share words with it), for showing "using what I know".
    pub fn relevant(&self, intent: &str) -> Vec<String> {
        self.facts().filter(|e| overlap(intent, &e.text) > 0).map(|e| e.text.clone()).collect()
    }

    /// Lessons from corrections of similar requests, newest first.
    pub fn lessons_for(&self, intent: &str) -> Vec<String> {
        let mut l: Vec<(usize, &Entry)> = self
            .entries
            .iter()
            .filter(|e| e.kind == "lesson")
            .map(|e| (overlap(intent, &e.intent), e))
            .filter(|(n, e)| *n >= 1 && (*n * 2 >= words(&e.intent).len().min(4)))
            .collect();
        l.sort_by_key(|(n, e)| (std::cmp::Reverse(*n), std::cmp::Reverse(e.ts)));
        l.into_iter().take(MAX_LESSONS).map(|(_, e)| format!("For “{}”, the user said: {}", e.intent, e.text)).collect()
    }
}

/// What a fact is about, for replacing an older one: "The user's brand is X" -> "brand".
fn subject(text: &str) -> String {
    let l = text.to_lowercase();
    let rest = l.strip_prefix("the user's ").or_else(|| l.strip_prefix("user's "));
    match rest {
        Some(r) => r.split(" is ").next().unwrap_or("").split(" are ").next().unwrap_or("").trim().to_string(),
        None => String::new(),
    }
}

/// Never keep passwords, codes or keys.
fn looks_secret(text: &str) -> bool {
    let l = text.to_lowercase();
    ["password", "passcode", "pin ", " pin", "otp", "api key", "secret", "token", "cvv", "card number", "unlock code"].iter().any(|w| l.contains(w))
        || text.split_whitespace().any(|w| w.len() >= 20 && w.chars().any(|c| c.is_ascii_digit()) && w.chars().any(|c| c.is_ascii_alphabetic()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_are_kept_replaced_and_found() {
        assert_eq!(as_fact("my brand is Acme"), "The user's brand is Acme");
        assert_eq!(as_fact("that I live in Hyderabad."), "The user lives in Hyderabad");
        assert_eq!(as_fact("I'm a designer"), "The user is a designer");
        let mut k = Knowledge::empty();
        assert!(k.add_fact("The user's brand is Acme"));
        assert!(k.add_fact("The user's manager is Ravi"));
        assert!(k.add_fact("The user's brand is Acme Studio"));
        assert_eq!(k.facts().count(), 2, "a newer fact about the brand replaces the old one");
        assert!(k.facts_for("post on my brand's page").iter().any(|f| f.contains("Acme Studio")));
        assert!(!k.add_fact("my gmail password is hunter2"), "secrets are never kept");
        assert_eq!(k.forget("manager"), 1);
        assert_eq!(k.facts().count(), 1);
    }

    #[test]
    fn lessons_come_back_for_similar_requests() {
        let mut k = Knowledge::empty();
        k.add_lesson("close the chrome window", "close the small profile window, not the main one");
        assert_eq!(k.lessons_for("close chrome").len(), 1);
        assert!(k.lessons_for("play music on spotify").is_empty());
    }
}
