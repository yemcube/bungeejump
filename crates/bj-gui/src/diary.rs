//! The diary: one line of JSON per thing that happened while you used bungeejump, kept on this PC
//! in `%LOCALAPPDATA%\bungeejump\diary.jsonl` (rotated at 10 MB). What it heard, what it ran, how
//! that ended (with the path of the run's detailed trace), questions, voice and microphone trouble,
//! and the requests you marked as wrong (with what you said went wrong). It is how a failure can be
//! looked into afterwards. Turned off in Settings, nothing is written.
//!
//! Sentences it ignored are written with their words only when short or command-like, so long
//! conversations near the microphone are not stored; otherwise only their length.

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static ON: AtomicBool = AtomicBool::new(true);
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
const MAX: u64 = 10 << 20;

pub fn path() -> PathBuf {
    bj_platform::data_dir().join("diary.jsonl")
}

pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::SeqCst);
    if !on {
        *FILE.lock().unwrap() = None;
    }
}

/// Write one event (`data` must be a JSON object). Adds the time.
pub fn write(ev: &str, mut data: Value) {
    if !ON.load(Ordering::SeqCst) {
        return;
    }
    if !data.is_object() {
        data = json!({ "data": data });
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    data["ts_ms"] = json!(now.as_millis() as u64);
    data["ev"] = json!(ev);
    let mut f = FILE.lock().unwrap();
    if f.is_none() {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(&p).map(|m| m.len() > MAX).unwrap_or(false) {
            let _ = std::fs::rename(&p, p.with_file_name("diary.old.jsonl"));
        }
        *f = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok();
    }
    if let Some(file) = f.as_mut() {
        if writeln!(file, "{data}").is_err() {
            *f = None;
        }
    }
}

/// The words of a sentence it did not act on: kept when short or command-like.
pub fn ignored_text(text: &str) -> Value {
    let words = text.split_whitespace().count();
    if words <= 8 || bj_voice::looks_like_command(text).is_some() {
        json!(text.trim())
    } else {
        json!(format!("({words} words, not kept)"))
    }
}

/// "That's wrong", "that didn't work": the last request failed, as far as the user is concerned.
pub fn is_flag(s: &str) -> bool {
    const FLAG: &[&str] = &[
        "that's wrong", "thats wrong", "that is wrong", "that was wrong", "that's not right", "that is not right", "not right",
        "that didn't work", "that did not work", "it didn't work", "it did not work", "didn't work", "that failed",
        "not what i asked", "not what i said", "that's not what i asked", "that's not what i said", "you got it wrong",
        "wrong one", "report that", "report it", "report this", "mark it wrong", "mark that wrong", "galat", "galat hai",
        "ye galat hai", "yeh galat hai", "kaam nahi kiya",
    ];
    let s = s.to_lowercase().replace(['\'', '\u{2019}', ',', '.', '!'], "");
    let s = s.trim();
    let s = s.strip_prefix("no ").unwrap_or(s).trim_start_matches("hey bungee ").trim_start_matches("bungee ");
    FLAG.iter().any(|f| f.replace('\'', "") == s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_and_privacy() {
        assert!(is_flag("that's wrong"));
        assert!(is_flag("No, that didn't work."));
        assert!(is_flag("galat hai"));
        assert!(!is_flag("open notepad"));
        assert!(!is_flag("wrong"));
        assert_eq!(ignored_text("open the thing"), json!("open the thing"));
        assert_eq!(ignored_text("so yesterday I was telling my friend about the movie we saw last week"), json!("(14 words, not kept)"));
    }
}
