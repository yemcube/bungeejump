//! Learning the user's habits, locally.
//!
//! Every finished request is appended to `%LOCALAPPDATA%\bungeejump\history.jsonl` with the
//! local weekday and time of day. From that file (and nothing else) bungeejump derives:
//! - routines: the same request on 3+ different days at a similar time (spread <= 60 min);
//! - app usage: what was launched, how often, and at what time of day;
//! - choices: which option the user picked for a vague request ("play some game").
//!
//! Nothing is sent anywhere and no model is trained: this is counting, with recent use weighted
//! more. `bj habits` shows it, `bj habits forget "..."` and `bj habits clear` remove it, and
//! `BJ_NO_HISTORY=1` turns recording off (the benchmarks set it).

use crate::catalog::{norm, now_secs};
use anyhow::Result;
use chrono::{Datelike, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    /// Unix seconds.
    pub ts: i64,
    /// Local weekday, 0 = Monday.
    pub dow: u8,
    /// Local minute of the day, 0..1440.
    pub min: u16,
    /// The request as typed (normalised when grouped).
    pub intent: String,
    /// reflex | planner | memory | choice
    pub route: String,
    /// The app or game launched or switched to, when there was one.
    #[serde(default)]
    pub app: Option<String>,
    /// For a choice: the kind of open-ended request it answered ("game", "music", ...).
    #[serde(default)]
    pub choice_for: Option<String>,
}

fn dir() -> PathBuf {
    std::env::var("BJ_DATA_DIR").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("bungeejump")
    })
}

pub fn enabled() -> bool {
    std::env::var("BJ_NO_HISTORY").map(|v| v.is_empty() || v == "0").unwrap_or(true)
}

/// Normalised request text used to group repeats ("Open Outlook, please" -> "open outlook").
pub fn norm_intent(s: &str) -> String {
    let n = norm(s);
    let n = n.strip_prefix("please ").unwrap_or(&n).to_string();
    n.strip_suffix(" please").unwrap_or(&n).to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Routine {
    pub intent: String,
    /// Typical local minute of the day.
    pub at_min: u16,
    /// Mean distance from that time, in minutes.
    pub spread_min: u16,
    pub days: &'static str,
    pub count: usize,
    pub last_ts: i64,
    /// What it usually ended up opening, if anything.
    pub app: Option<String>,
}

impl Routine {
    pub fn label(&self) -> String {
        format!("{:02}:{:02} {}", self.at_min / 60, self.at_min % 60, self.days)
    }
}

#[derive(Debug, Default)]
pub struct History {
    pub events: Vec<Event>,
}

/// Circular distance between two minutes of the day.
pub fn min_dist(a: u16, b: u16) -> u16 {
    let d = (a as i32 - b as i32).unsigned_abs() as u16 % 1440;
    d.min(1440 - d)
}

fn circular_mean(mins: &[u16]) -> u16 {
    let (mut x, mut y) = (0.0f64, 0.0f64);
    for &m in mins {
        let a = m as f64 / 1440.0 * std::f64::consts::TAU;
        x += a.cos();
        y += a.sin();
    }
    let a = y.atan2(x).rem_euclid(std::f64::consts::TAU);
    ((a / std::f64::consts::TAU * 1440.0).round() as u16) % 1440
}

/// Weight of an event by age: half-life 21 days.
fn decay(age_secs: i64) -> f64 {
    0.5f64.powf(age_secs.max(0) as f64 / (21.0 * 86400.0))
}

impl History {
    pub fn path() -> PathBuf {
        dir().join("history.jsonl")
    }

    pub fn load() -> History {
        let events = std::fs::read_to_string(Self::path())
            .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default();
        History { events }
    }

    /// Append one event stamped with the local time now.
    pub fn record(intent: &str, route: &str, app: Option<&str>, choice_for: Option<&str>) {
        if !enabled() || intent.trim().is_empty() {
            return;
        }
        let now = Local::now();
        let ev = Event {
            ts: now.timestamp(),
            dow: now.weekday().num_days_from_monday() as u8,
            min: (now.hour() * 60 + now.minute()) as u16,
            intent: intent.trim().to_string(),
            route: route.into(),
            app: app.map(String::from),
            choice_for: choice_for.map(String::from),
        };
        let _ = std::fs::create_dir_all(dir());
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(Self::path()) {
            let _ = writeln!(f, "{}", serde_json::to_string(&ev).unwrap_or_default());
        }
    }

    pub fn rewrite(&self) -> Result<()> {
        let _ = std::fs::create_dir_all(dir());
        let text: String = self.events.iter().map(|e| serde_json::to_string(e).unwrap_or_default() + "\n").collect();
        std::fs::write(Self::path(), text)?;
        Ok(())
    }

    /// Remove every event whose request matches `intent` (normalised). Returns how many.
    pub fn forget(&mut self, intent: &str) -> Result<usize> {
        let n = norm_intent(intent);
        let before = self.events.len();
        self.events.retain(|e| norm_intent(&e.intent) != n && e.app.as_deref().map(norm) != Some(n.clone()));
        self.rewrite()?;
        Ok(before - self.events.len())
    }

    pub fn clear() -> Result<()> {
        let p = Self::path();
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }

    /// Requests repeated on 3+ different days at a similar time of day (last 60 days).
    pub fn routines(&self, now_ts: i64) -> Vec<Routine> {
        let recent: Vec<&Event> = self.events.iter().filter(|e| now_ts - e.ts <= 60 * 86400).collect();
        let mut groups: std::collections::BTreeMap<String, Vec<&Event>> = Default::default();
        for e in recent {
            groups.entry(norm_intent(&e.intent)).or_default().push(e);
        }
        let mut out = Vec::new();
        for (intent, evs) in groups {
            let days: std::collections::BTreeSet<i64> = evs.iter().map(|e| local_day(e.ts)).collect();
            if evs.len() < 3 || days.len() < 3 {
                continue;
            }
            let mins: Vec<u16> = evs.iter().map(|e| e.min).collect();
            let at = circular_mean(&mins);
            let spread = (mins.iter().map(|&m| min_dist(m, at) as u32).sum::<u32>() / mins.len() as u32) as u16;
            if spread > 60 {
                continue;
            }
            let days_label = if evs.iter().all(|e| e.dow < 5) {
                "weekdays"
            } else if evs.iter().all(|e| e.dow >= 5) {
                "weekends"
            } else {
                "any day"
            };
            // The most common app this request ended in.
            let mut apps: std::collections::HashMap<&str, usize> = Default::default();
            for e in &evs {
                if let Some(a) = e.app.as_deref() {
                    *apps.entry(a).or_default() += 1;
                }
            }
            let app = apps.into_iter().max_by_key(|(_, c)| *c).map(|(a, _)| a.to_string());
            let last_ts = evs.iter().map(|e| e.ts).max().unwrap_or(0);
            out.push(Routine { intent, at_min: at, spread_min: spread, days: days_label, count: evs.len(), last_ts, app });
        }
        out.sort_by(|a, b| a.at_min.cmp(&b.at_min));
        out
    }

    /// Routines due within `window` minutes of now, on a matching day, not already done today.
    pub fn due(&self, now_ts: i64, now_dow: u8, now_min: u16, window: u16) -> Vec<Routine> {
        let today = local_day(now_ts);
        let mut v: Vec<Routine> = self
            .routines(now_ts)
            .into_iter()
            .filter(|r| min_dist(r.at_min, now_min) <= window)
            .filter(|r| match r.days {
                "weekdays" => now_dow < 5,
                "weekends" => now_dow >= 5,
                _ => true,
            })
            .filter(|r| !self.events.iter().any(|e| norm_intent(&e.intent) == r.intent && local_day(e.ts) == today))
            .collect();
        v.sort_by(|a, b| b.count.cmp(&a.count));
        v
    }

    /// Usage signals for one app name: (weighted launches, weighted launches within 90 min of
    /// `now_min`, weighted times it was picked for an open-ended request of kind `phrase`).
    pub fn signals(&self, app: &str, phrase: &str, now_ts: i64, now_min: u16) -> (f64, f64, f64) {
        let a = norm(app);
        let p = norm_intent(phrase);
        let (mut all, mut near, mut picked) = (0.0, 0.0, 0.0);
        for e in &self.events {
            if e.app.as_deref().map(norm).as_deref() != Some(a.as_str()) {
                continue;
            }
            let w = decay(now_ts - e.ts);
            all += w;
            if min_dist(e.min, now_min) <= 90 {
                near += w;
            }
            if e.choice_for.as_deref().map(norm_intent).as_deref() == Some(p.as_str()) {
                picked += w;
            }
        }
        (all, near, picked)
    }

    /// Apps launched in a part of the day, most used first: (app, count).
    pub fn top_apps(&self, from_min: u16, to_min: u16, now_ts: i64) -> Vec<(String, usize)> {
        let mut m: std::collections::HashMap<String, usize> = Default::default();
        for e in self.events.iter().filter(|e| now_ts - e.ts <= 60 * 86400 && e.min >= from_min && e.min < to_min) {
            if let Some(a) = &e.app {
                *m.entry(a.clone()).or_default() += 1;
            }
        }
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }

    /// Human-readable summary for `bj habits`.
    pub fn report(&self) -> String {
        let now = now_secs();
        let mut s = String::new();
        s += &format!("History: {} events in {}\n", self.events.len(), Self::path().display());
        if !enabled() {
            s += "(recording is off: BJ_NO_HISTORY is set)\n";
        }
        let rs = self.routines(now);
        s += "\nRoutines (same request on 3+ days at a similar time):\n";
        if rs.is_empty() {
            s += "  none yet\n";
        }
        for r in &rs {
            let app = r.app.as_ref().map(|a| format!(" -> {a}")).unwrap_or_default();
            s += &format!("  {:<16} \"{}\"{}  ({} times, +/- {} min)\n", r.label(), r.intent, app, r.count, r.spread_min);
        }
        s += "\nMost used apps (last 60 days):\n";
        let mut any = false;
        for (label, a, b) in [("morning", 300u16, 720u16), ("afternoon", 720, 1020), ("evening", 1020, 1440), ("night", 0, 300)] {
            let top = self.top_apps(a, b, now);
            if top.is_empty() {
                continue;
            }
            any = true;
            let list: Vec<String> = top.iter().take(5).map(|(n, c)| format!("{n} ({c})")).collect();
            s += &format!("  {label:<10} {}\n", list.join(", "));
        }
        if !any {
            s += "  none yet\n";
        }
        let mut picks: std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>> = Default::default();
        for e in &self.events {
            if let (Some(p), Some(a)) = (&e.choice_for, &e.app) {
                *picks.entry(norm_intent(p)).or_default().entry(a.clone()).or_default() += 1;
            }
        }
        if !picks.is_empty() {
            s += "\nYour picks for open-ended requests (by kind):\n";
            for (p, m) in picks {
                let list: Vec<String> = m.iter().map(|(a, c)| format!("{a} x{c}")).collect();
                s += &format!("  \"{p}\": {}\n", list.join(", "));
            }
        }
        s
    }
}

fn local_day(ts: i64) -> i64 {
    match Local.timestamp_opt(ts, 0) {
        chrono::LocalResult::Single(d) => d.date_naive().num_days_from_ce() as i64,
        _ => ts / 86400,
    }
}

pub fn local_now() -> (i64, u8, u16) {
    let now = Local::now();
    (now.timestamp(), now.weekday().num_days_from_monday() as u8, (now.hour() * 60 + now.minute()) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(day: i64, min: u16, intent: &str, app: Option<&str>) -> Event {
        // Noon UTC of day N keeps local_day distinct per N in any time zone.
        Event { ts: 1_790_000_000 + day * 86400 + 43200, dow: (day % 7) as u8, min, intent: intent.into(), route: "reflex".into(), app: app.map(String::from), choice_for: None }
    }

    #[test]
    fn finds_routines() {
        let mut h = History::default();
        for (d, m) in [(0, 540), (1, 550), (2, 530), (3, 545)] {
            h.events.push(ev(d, m, "Open Outlook", Some("Outlook")));
        }
        // Same request but scattered over the day: not a routine.
        for (d, m) in [(0, 100), (1, 700), (2, 1300)] {
            h.events.push(ev(d, m, "open calculator", Some("Calculator")));
        }
        // Repeated on one day only: not a routine.
        for m in [600, 605, 610] {
            h.events.push(ev(5, m, "open paint", Some("Paint")));
        }
        let now = 1_790_000_000 + 10 * 86400;
        let r = h.routines(now);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].intent, "open outlook");
        assert!((535..=545).contains(&r[0].at_min));
        assert_eq!(r[0].days, "weekdays");
        assert_eq!(r[0].app.as_deref(), Some("Outlook"));
        // Around midnight: the mean wraps correctly.
        assert!(min_dist(circular_mean(&[1430, 10, 1435, 5]), 0) <= 2);
    }

    #[test]
    fn signals_prefer_recent_and_time() {
        let mut h = History::default();
        for d in 0..5 {
            let mut e = ev(d, 1290, "play some game", Some("Hades"));
            e.choice_for = Some("game".into());
            h.events.push(e);
        }
        h.events.push(ev(1, 600, "open rocket league", Some("Rocket League")));
        let now = 1_790_000_000 + 6 * 86400;
        let (a, n, p) = h.signals("Hades", "game", now, 1300);
        let (a2, n2, _) = h.signals("Rocket League", "game", now, 1300);
        assert!(a > a2 && n > 0.0 && n2 == 0.0 && p > 0.0);
    }
}
