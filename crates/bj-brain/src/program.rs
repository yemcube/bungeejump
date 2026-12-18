//! Action-program format (review E1): JSONL, one step per line, optional `then` expectation,
//! exactly one final line. The parser is tolerant: narration lines are skipped and a JSON array on
//! one line is expanded (both seen in Spike P).

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Digest id such as "e12".
    Id(String),
    Query { role: Option<String>, name: Option<String>, name_re: Option<String>, automation_id: Option<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expect {
    Appears { role: Option<String>, name_re: Option<String> },
    Gone(Target),
    Value { target: Target, re: String },
    TitleRe(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Press(Target),
    SetValue(Target, String),
    Type(String),
    Key(String),
    Menu(Vec<String>),
    Select(Target, String),
    FindInList(Target, String),
    Toggle(Target, bool),
    Focus(Target),
    /// Rest the mouse on an element: shows what appears only on hover (menus, cards, tooltips).
    Hover(Target),
    Scroll { target: Target, down: bool, amount: u32 },
    /// `fresh`: the intent needs a new, empty document in the app.
    OpenApp { name: String, fresh: bool },
    Wait(u64),
    /// Click a pixel of the attached screenshot (vision fallback for apps without an accessibility tree).
    /// `button`: left/right/middle; `count` 2 = double click.
    ClickAt { x: i32, y: i32, button: String, count: u8 },
    /// Drag on the screenshot from one pixel to another (draw, move, resize, select an area).
    DragAt { from: (i32, i32), to: (i32, i32) },
    /// Mouse wheel over a pixel of the screenshot.
    ScrollAt { x: i32, y: i32, down: bool, amount: u32 },
    /// Open a web address, optionally in a named browser.
    OpenUrl { url: String, browser: Option<String> },
    /// Ask for a screenshot with the next SCREEN (canvas content is not in the accessibility tree).
    Look,
    /// Take a photo with the user's webcam and attach it to the next SCREEN.
    Camera,
    /// Paste an SVG document (design tools turn it into editable shapes and text).
    PasteSvg(String),
    /// Close the SCREEN's window (the window itself, never another window of the app).
    CloseWindow,
    /// Move and size the SCREEN's window: "left", "right", "top", "bottom" (halves), "top-left",
    /// "top-right", "bottom-left", "bottom-right", "quarter" (nearest corner), "left-third",
    /// "center-third", "right-third", "center", "maximize", "next-monitor".
    Place(String),
}

#[derive(Debug, Clone)]
pub struct Step {
    pub op: Op,
    pub then: Option<Expect>,
    /// Model may only *raise* sensitivity; the runtime computes risk itself (review C3).
    pub sensitive: bool,
    /// Settle delay after the step when the model asked for one in place of an expectation.
    pub settle_ms: u64,
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Final {
    /// Optional check that the outcome is on screen.
    Done(Option<Expect>),
    Replan(String),
    Ask(String),
    Fail(String),
    /// The intent was a question; this is the short answer to say to the user.
    Answer(String),
    /// The planner does not know how: search the web for this and give it the how-to.
    Lookup(String),
}

#[derive(Debug, Clone)]
pub enum Line {
    Step(Step),
    Final(Final),
    Narration(String),
    /// The stages of a longer task, in the user's words (shown as "step 2 of 4").
    Plan(Vec<String>),
    /// The plan stage the following steps belong to (1-based).
    At(usize),
    /// A lasting fact about the user to keep ("The user's brand is Acme").
    Remember(String),
}

pub fn parse_line(line: &str) -> Vec<Result<Line>> {
    let l = line.trim().trim_start_matches("```jsonl").trim_start_matches("```json").trim_start_matches("```").trim();
    if l.is_empty() {
        return vec![];
    }
    match serde_json::from_str::<Value>(l) {
        Ok(Value::Array(items)) => items.iter().map(|v| parse_value(v, &v.to_string())).collect(),
        Ok(v @ Value::Object(_)) => vec![parse_value(&v, l)],
        Ok(_) | Err(_) => vec![Ok(Line::Narration(l.to_string()))],
    }
}

fn parse_value(v: &Value, raw: &str) -> Result<Line> {
    let o = v.as_object().ok_or_else(|| anyhow!("step is not an object"))?;
    if let Some(d) = o.get("done") {
        let check = match d.as_object() {
            Some(m) if !m.is_empty() => Some(parse_expect(d)?),
            _ => None,
        };
        return Ok(Line::Final(Final::Done(check)));
    }
    if let Some(p) = o.get("plan").and_then(|p| p.as_array()) {
        let stages: Vec<String> = p.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).take(8).collect();
        if !stages.is_empty() && o.get("do").is_none() {
            return Ok(Line::Plan(stages));
        }
    }
    if o.get("do").is_none() {
        if let Some(n) = o.get("at").and_then(|x| x.as_u64()) {
            return Ok(Line::At(n.max(1) as usize));
        }
        if let Some(r) = o.get("remember").and_then(|x| x.as_str()) {
            return Ok(Line::Remember(r.trim().to_string()));
        }
    }
    for (k, f) in [("replan", Final::Replan as fn(String) -> Final), ("ask", Final::Ask), ("fail", Final::Fail), ("answer", Final::Answer), ("lookup", Final::Lookup)] {
        if let Some(x) = o.get(k) {
            let s = x.as_str().map(String::from).unwrap_or_else(|| x.to_string());
            return Ok(Line::Final(f(s)));
        }
    }
    let verb = o.get("do").and_then(|d| d.as_str()).ok_or_else(|| anyhow!("missing \"do\""))?;
    let s = |k: &str| o.get(k).and_then(|x| x.as_str()).map(String::from);
    let need = |k: &str| s(k).ok_or_else(|| anyhow!("{verb}: missing {k:?}"));
    let int = |k: &str| -> Result<i32> {
        o.get(k).and_then(|x| x.as_f64()).map(|f| f.round() as i32).ok_or_else(|| anyhow!("{verb} needs {k}"))
    };
    let target = || o.get("target").ok_or_else(|| anyhow!("{verb}: missing target")).and_then(parse_target);
    let op = match verb {
        "press" | "click" | "invoke" => Op::Press(target()?),
        "set_value" => Op::SetValue(target()?, need("text")?),
        "type" => Op::Type(need("text")?),
        "key" | "keys" => Op::Key(need("keys").or_else(|_| need("key"))?),
        "menu" => Op::Menu(
            o.get("path").and_then(|p| p.as_array()).ok_or_else(|| anyhow!("menu: missing path"))?
                .iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        ),
        "select" => Op::Select(target()?, need("option")?),
        "find_in_list" => Op::FindInList(target()?, need("text")?),
        "toggle" => Op::Toggle(target()?, o.get("state").and_then(|x| x.as_bool()).unwrap_or(true)),
        "focus" => Op::Focus(target()?),
        "hover" => Op::Hover(target()?),
        "scroll" => Op::Scroll {
            target: target()?,
            down: s("direction").map(|d| d != "up").unwrap_or(true),
            amount: o.get("amount").and_then(|x| x.as_u64()).unwrap_or(3) as u32,
        },
        "open_app" => Op::OpenApp { name: need("name")?, fresh: o.get("new").and_then(|x| x.as_bool()).unwrap_or(false) },
        "click_at" | "double_click_at" | "right_click_at" => Op::ClickAt {
            x: int("x")?,
            y: int("y")?,
            button: s("button").unwrap_or_else(|| if verb == "right_click_at" { "right".into() } else { "left".into() }),
            count: if verb == "double_click_at" || o.get("double").and_then(|x| x.as_bool()).unwrap_or(false) { 2 } else { 1 },
        },
        "drag_at" | "drag" => Op::DragAt { from: (int("x1")?, int("y1")?), to: (int("x2")?, int("y2")?) },
        "scroll_at" => Op::ScrollAt {
            x: int("x")?,
            y: int("y")?,
            down: s("direction").map(|d| d != "up").unwrap_or(true),
            amount: o.get("amount").and_then(|x| x.as_u64()).unwrap_or(3).min(30) as u32,
        },
        "open_url" | "go_to" | "navigate" => Op::OpenUrl { url: need("url")?, browser: s("browser").filter(|b| !b.is_empty()) },
        "look" | "screenshot" => Op::Look,
        "camera" | "webcam" | "photo" => Op::Camera,
        "paste_svg" | "svg" | "draw_svg" => {
            let svg = need("svg").or_else(|_| need("text"))?;
            if !svg.trim_start().starts_with("<svg") && !svg.trim_start().starts_with("<?xml") {
                bail!("paste_svg: \"svg\" must be an <svg> document");
            }
            Op::PasteSvg(svg)
        }
        "close_window" | "close" => Op::CloseWindow,
        "place" | "move_window" | "snap" => Op::Place(need("where").or_else(|_| need("to"))?.to_lowercase()),
        "wait" => Op::Wait(o.get("ms").and_then(|x| x.as_u64()).unwrap_or(300).min(5000)),
        other => bail!("unknown verb {other:?}"),
    };
    // A malformed expectation must not cost the action: keep the step, drop the check.
    // {"wait": N} (not an expectation) becomes a settle delay after the step.
    let mut settle_ms = 0;
    let then = match o.get("then") {
        Some(t) => match parse_expect(t) {
            Ok(e) => Some(e),
            Err(_) => {
                settle_ms = t.get("wait").or_else(|| t.get("ms")).and_then(|x| x.as_u64()).unwrap_or(0).min(3000);
                None
            }
        },
        None => None,
    };
    let sensitive = o.get("sensitive").and_then(|x| x.as_bool()).unwrap_or(false);
    Ok(Line::Step(Step { op, then, sensitive, settle_ms, raw: raw.to_string() }))
}

pub fn parse_target(v: &Value) -> Result<Target> {
    match v {
        Value::String(s) => Ok(Target::Id(s.clone())),
        Value::Object(o) => {
            let g = |k: &str| o.get(k).and_then(|x| x.as_str()).map(String::from);
            if let Some(id) = g("id") {
                return Ok(Target::Id(id));
            }
            let t = Target::Query { role: g("role"), name: g("name"), name_re: g("name_re"), automation_id: g("aid").or_else(|| g("automation_id")) };
            if t == (Target::Query { role: None, name: None, name_re: None, automation_id: None }) {
                bail!("empty selector");
            }
            Ok(t)
        }
        _ => bail!("bad target {v}"),
    }
}

fn parse_expect(v: &Value) -> Result<Expect> {
    let o = v.as_object().ok_or_else(|| anyhow!("then must be an object"))?;
    if let Some(a) = o.get("appears") {
        let g = |k: &str| a.get(k).and_then(|x| x.as_str()).map(String::from);
        return Ok(Expect::Appears { role: g("role"), name_re: g("name_re").or_else(|| g("name").map(|n| regex_escape(&n))) });
    }
    if let Some(g) = o.get("gone") {
        return Ok(Expect::Gone(parse_target(g)?));
    }
    if let Some(val) = o.get("value") {
        let t = val.get("target").ok_or_else(|| anyhow!("value: missing target"))?;
        let re = val.get("re").and_then(|x| x.as_str()).unwrap_or(".*").to_string();
        return Ok(Expect::Value { target: parse_target(t)?, re });
    }
    if let Some(t) = o.get("title_re").and_then(|x| x.as_str()) {
        return Ok(Expect::TitleRe(t.to_string()));
    }
    bail!("unknown expectation {v}")
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps_finals_and_noise() {
        let p = |s: &str| parse_line(s).into_iter().map(|r| r.unwrap()).collect::<Vec<_>>();
        assert!(matches!(p(r#"{"do":"press","target":"e3","then":{"gone":"e3"}}"#)[0], Line::Step(_)));
        assert!(matches!(p(r#"{"done":{}}"#)[0], Line::Final(Final::Done(None))));
        assert!(matches!(&p(r#"{"lookup":"vs code default terminal powershell"}"#)[0], Line::Final(Final::Lookup(q)) if q.starts_with("vs code")));
        match &p(r#"{"do":"toggle","target":"e7","state":true,"then":{"wait":300}}"#)[0] {
            Line::Step(s) => assert!(s.then.is_none() && s.settle_ms == 300),
            _ => panic!("step with a malformed expectation must be kept"),
        }
        assert!(matches!(p("I will ignore that.")[0], Line::Narration(_)));
        assert_eq!(p(r#"[{"do":"key","keys":"f2"},{"replan":"x"}]"#).len(), 2);
        let Line::Step(s) = &p(r#"{"do":"set_value","target":{"role":"edit","name":"File name:"},"text":"a.txt"}"#)[0] else { panic!() };
        assert!(matches!(&s.op, Op::SetValue(Target::Query { .. }, t) if t == "a.txt"));
        let Line::Step(s) = &p(r#"{"do":"click_at","x":412,"y":88}"#)[0] else { panic!() };
        assert!(matches!(&s.op, Op::ClickAt { x: 412, y: 88, count: 1, button } if button == "left"));
        let Line::Step(s) = &p(r#"{"do":"double_click_at","x":1,"y":2}"#)[0] else { panic!() };
        assert!(matches!(&s.op, Op::ClickAt { count: 2, .. }));
        let Line::Step(s) = &p(r#"{"do":"drag_at","x1":10,"y1":20,"x2":110.4,"y2":220}"#)[0] else { panic!() };
        assert_eq!(s.op, Op::DragAt { from: (10, 20), to: (110, 220) });
        let Line::Step(s) = &p(r#"{"do":"open_url","url":"https://mail.google.com","browser":"chrome"}"#)[0] else { panic!() };
        assert!(matches!(&s.op, Op::OpenUrl { browser: Some(b), .. } if b == "chrome"));
        assert!(matches!(&p(r#"{"do":"look"}"#)[0], Line::Step(Step { op: Op::Look, .. })));
        assert!(matches!(&p(r#"{"do":"camera"}"#)[0], Line::Step(Step { op: Op::Camera, .. })));
        assert!(matches!(&p(r#"{"do":"paste_svg","svg":"<svg width=\"10\"/>"}"#)[0], Line::Step(Step { op: Op::PasteSvg(x), .. }) if x.starts_with("<svg")));
        assert!(parse_line(r#"{"do":"paste_svg","svg":"a rectangle"}"#)[0].is_err());
        assert!(parse_line(r#"{"do":"click_at","x":5}"#)[0].is_err(), "click_at without y is an error");
        assert!(matches!(&p(r#"{"plan":["Open YouTube","Find the channel","Subscribe"]}"#)[0], Line::Plan(v) if v.len() == 3));
        assert!(matches!(&p(r#"{"at":2}"#)[0], Line::At(2)));
        assert!(matches!(&p(r#"{"remember":"The user's brand is Acme"}"#)[0], Line::Remember(r) if r.contains("Acme")));
        assert!(matches!(&p(r#"{"do":"place","where":"Top-Left"}"#)[0], Line::Step(Step { op: Op::Place(w), .. }) if w == "top-left"));
        assert!(matches!(&p(r#"{"do":"close_window"}"#)[0], Line::Step(Step { op: Op::CloseWindow, .. })));
    }
}
