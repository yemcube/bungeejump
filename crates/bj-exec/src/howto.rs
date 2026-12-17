//! How-to answers found on the web (`{"lookup":...}`), kept on disk: asking the same thing again
//! costs nothing and takes no time.

use serde_json::{json, Value};
use std::io::Write;

const MAX_AGE_DAYS: u64 = 60;

fn file() -> std::path::PathBuf {
    bj_platform::data_dir().join("howto.jsonl")
}

fn key(q: &str) -> String {
    q.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn get(q: &str) -> Option<String> {
    let k = key(q);
    let text = std::fs::read_to_string(file()).ok()?;
    text.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["q"] == k.as_str() && now().saturating_sub(v["at"].as_u64().unwrap_or(0)) < MAX_AGE_DAYS * 86400)
        .and_then(|v| v["a"].as_str().map(String::from))
}

pub fn put(q: &str, a: &str) {
    let line = json!({ "q": key(q), "a": a, "at": now() }).to_string();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file()) {
        let _ = writeln!(f, "{line}");
    }
}
