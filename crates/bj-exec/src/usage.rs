//! Planner token usage and estimated cost, one line per model call in
//! `%LOCALAPPDATA%\bungeejump\usage.jsonl`. Speech recognition runs locally and costs nothing.

use bj_brain::PlanStats;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

fn path() -> std::path::PathBuf {
    bj_platform::data_dir().join("usage.jsonl")
}

/// USD per million tokens: (input, output, cache read, cache write). None = unknown price.
pub fn price(model: &str) -> Option<(f64, f64, f64, f64)> {
    let m = model.to_lowercase();
    let (i, o) = if m.contains("haiku-5-5") || m.contains("haiku-5.5") {
        (0.10, 0.50)
    } else if m.contains("haiku-4-5") {
        (1.0, 5.0)
    } else if m.contains("sonnet-5") {
        (2.0, 10.0)
    } else if m.contains("sonnet-4") {
        (3.0, 15.0)
    } else if m.contains("opus-5-5") {
        (4.0, 20.0)
    } else if m.contains("opus") {
        (5.0, 25.0)
    } else if m.contains("fable-5-2") || m.contains("mythos-5-2") {
        (8.0, 40.0)
    } else if m.contains("fable") || m.contains("mythos") {
        (10.0, 50.0)
    } else if m.starts_with("ollama:") || m.starts_with("lmstudio:") || m.starts_with("vllm:") {
        (0.0, 0.0)
    } else {
        return None;
    };
    Some((i, o, i * 0.1, i * 1.25))
}

pub fn cost(model: &str, input: u64, output: u64, cache_read: u64, cache_write: u64) -> Option<f64> {
    let (i, o, cr, cw) = price(model)?;
    Some((input as f64 * i + output as f64 * o + cache_read as f64 * cr + cache_write as f64 * cw) / 1e6)
}

/// Append one model call. `planner` is "provider:model".
pub fn record(stats: &PlanStats, planner: &str) {
    if stats.input_tokens + stats.output_tokens + stats.cache_read == 0 {
        return;
    }
    let model = if stats.model.is_empty() { planner.to_string() } else { stats.model.clone() };
    let local = planner.starts_with("ollama") || planner.starts_with("lmstudio") || planner.starts_with("vllm");
    let c = if local { Some(0.0) } else { cost(&model, stats.input_tokens, stats.output_tokens, stats.cache_read, stats.cache_write) };
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = json!({ "ts": ts, "planner": planner, "model": model, "in": stats.input_tokens, "out": stats.output_tokens,
                       "cache_read": stats.cache_read, "cache_write": stats.cache_write, "usd": c,
                       "ms": stats.total.as_millis() as u64 });
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}

#[derive(Debug, Clone, Default)]
pub struct Totals {
    pub calls: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub usd: f64,
    /// Calls whose price is unknown (not counted in `usd`).
    pub unpriced: u64,
    pub avg_ms: f64,
}

impl Totals {
    fn add(&mut self, v: &Value) {
        self.calls += 1;
        self.input += v["in"].as_u64().unwrap_or(0);
        self.output += v["out"].as_u64().unwrap_or(0);
        self.cache_read += v["cache_read"].as_u64().unwrap_or(0);
        self.cache_write += v["cache_write"].as_u64().unwrap_or(0);
        match v["usd"].as_f64() {
            Some(c) => self.usd += c,
            None => self.unpriced += 1,
        }
        let ms = v["ms"].as_f64().unwrap_or(0.0);
        self.avg_ms += (ms - self.avg_ms) / self.calls as f64;
    }
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub today: Totals,
    pub week: Totals,
    pub month: Totals,
    pub all: Totals,
    /// Calls per day for the last 14 days, oldest first: (tokens, usd).
    pub daily: Vec<(u64, f64)>,
    /// Per model over everything: (model, totals), most used first.
    pub models: Vec<(String, Totals)>,
}

/// Local midnight is approximated with the system's UTC offset at call time (good enough for a meter).
pub fn summary() -> Summary {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let offset = local_offset_secs();
    let day = |ts: u64| (ts as i64 + offset).div_euclid(86_400);
    let today = day(now);
    let mut s = Summary { daily: vec![(0, 0.0); 14], ..Default::default() };
    let mut models: Vec<(String, Totals)> = vec![];
    let text = std::fs::read_to_string(path()).unwrap_or_default();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ts = v["ts"].as_u64().unwrap_or(0);
        let d = today - day(ts);
        s.all.add(&v);
        if d < 30 {
            s.month.add(&v);
        }
        if d < 7 {
            s.week.add(&v);
        }
        if d == 0 {
            s.today.add(&v);
        }
        if (0..14).contains(&d) {
            let slot = &mut s.daily[13 - d as usize];
            slot.0 += v["in"].as_u64().unwrap_or(0) + v["out"].as_u64().unwrap_or(0) + v["cache_read"].as_u64().unwrap_or(0);
            slot.1 += v["usd"].as_f64().unwrap_or(0.0);
        }
        let m = v["model"].as_str().unwrap_or("?").to_string();
        match models.iter_mut().find(|(k, _)| *k == m) {
            Some((_, t)) => t.add(&v),
            None => {
                let mut t = Totals::default();
                t.add(&v);
                models.push((m, t));
            }
        }
    }
    models.sort_by(|a, b| b.1.calls.cmp(&a.1.calls));
    s.models = models;
    s
}

pub fn clear() -> std::io::Result<()> {
    match std::fs::remove_file(path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn local_offset_secs() -> i64 {
    // GetTimeZoneInformation without pulling in more bindings: compare local and UTC via the C runtime.
    extern "C" {
        fn _get_timezone(seconds: *mut i32) -> i32;
        fn _get_dstbias(seconds: *mut i32) -> i32;
        fn _tzset();
    }
    unsafe {
        _tzset();
        let (mut tz, mut dst) = (0i32, 0i32);
        _get_timezone(&mut tz);
        _get_dstbias(&mut dst);
        -(tz as i64)
    }
}
#[cfg(unix)]
fn local_offset_secs() -> i64 {
    // localtime_r fills tm_gmtoff (seconds east of UTC, DST included). The struct is declared up to
    // tm_gmtoff, with room to spare for the fields after it on every Unix.
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        tm_gmtoff: std::ffi::c_long,
        _rest: [usize; 4],
    }
    extern "C" {
        fn time(t: *mut i64) -> i64;
        fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    }
    unsafe {
        let now = time(std::ptr::null_mut());
        let mut tm: Tm = std::mem::zeroed();
        if localtime_r(&now, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
}
#[cfg(not(any(windows, unix)))]
fn local_offset_secs() -> i64 {
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn prices() {
        let c = super::cost("claude-haiku-5-5", 1_000_000, 1_000_000, 0, 0).unwrap();
        assert!((c - 0.60).abs() < 1e-9);
        assert_eq!(super::cost("ollama:qwen3.8:27b", 5000, 5000, 0, 0), Some(0.0));
        assert!(super::cost("mystery-model", 1, 1, 0, 0).is_none());
    }
}
