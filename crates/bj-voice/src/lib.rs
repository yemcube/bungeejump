//! Hands-free voice input for bungeejump.
//!
//! Pipeline (all on this PC, nothing is sent anywhere):
//!   microphone (cpal, WASAPI) -> 16 kHz mono -> speech detector (Silero neural VAD, 32 ms frames;
//!   adaptive energy if the Silero model is missing) -> utterance -> Whisper (whisper.cpp, GPU when
//!   built with `cuda`) -> text + confidence -> (low confidence) second decode with beam search to
//!   double-check -> command / wake word check.
//!
//! Latency after you stop talking: end-of-speech detection (`silence_ms`, 400 ms default) plus
//! transcription (large-v3-turbo on an RTX-class GPU or base.en on CPU: ~0.1-0.3 s for a command).

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState, WhisperVadContext, WhisperVadContextParams};

pub mod denoise;
pub mod echo;
pub mod tts;
pub mod worker;

pub const RATE: usize = 16_000;
/// 32 ms: the frame size Silero VAD works in.
const FRAME: usize = 512;
const FRAME_MS: u32 = 32;

/// Names Whisper writes for the wake word "Bungee".
const WAKE: &[&str] = &["bungee", "bungie", "bungy", "bungi", "bunjee", "bunji", "bunjie", "bunge", "bungey", "bungees", "bungies", "bunjy", "bunchy", "bundgee"];

/// What a transcript means for us.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// A command: "Bungee, open Spotify", or (always-on mode) "open Spotify".
    Command(String),
    /// "Bungee." alone: the next sentence (within a few seconds) is the command.
    WakeOnly,
    /// Speech that is not for us: ignored.
    Other(String),
}

/// When speech counts as a command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WakeMode {
    /// No wake word: any sentence that sounds like a command ("open Spotify", "volume up").
    Always,
    /// Only sentences that start with "Bungee".
    WakeWord,
}

/// Lowercase words; drops punctuation but keeps dots and colons inside words ("amazon.com", "10:30")
/// and a trailing "%".
pub fn norm(s: &str) -> String {
    let chars: Vec<char> = s.to_lowercase().chars().collect();
    let mut t = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        let inner = (c == '.' || c == ':') && i > 0 && i + 1 < chars.len() && chars[i - 1].is_alphanumeric() && chars[i + 1].is_alphanumeric();
        t.push(if c.is_alphanumeric() || c == '\'' || c == '%' || inner { c } else { ' ' });
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Fillers people put before a command ("hey", "please", "can you", "okay now").
const LEAD: &[&str] = &["hey", "ok", "okay", "hi", "yo", "hello", "please", "now", "and", "so", "um", "uh", "hmm", "oh", "then", "also", "just", "kindly", "quickly", "bro", "dude"];
const ASK: &[&[&str]] = &[&["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"], &["i", "want", "you", "to"], &["i", "want", "to"], &["i", "need", "to"], &["i", "would", "like", "to"], &["i'd", "like", "to"], &["let's"], &["lets"], &["let", "us"], &["go", "ahead", "and"]];

/// Words a spoken command starts with (after fillers).
const VERBS: &[&str] = &[
    "open", "launch", "start", "run", "close", "quit", "exit", "kill", "play", "pause", "resume", "stop", "next", "previous",
    "skip", "mute", "unmute", "volume", "set", "turn", "increase", "decrease", "raise", "lower", "reduce", "switch", "go",
    "show", "hide", "minimize", "minimise", "maximize", "maximise", "restore", "search", "find", "look", "google", "type",
    "write", "enter", "click", "press", "tap", "select", "choose", "pick", "scroll", "zoom", "copy", "paste", "cut", "undo",
    "redo", "save", "send", "reply", "forward", "call", "message", "text", "email", "mail", "create", "make", "new", "add",
    "delete", "remove", "rename", "move", "refresh", "reload", "lock", "sleep", "shutdown", "shut", "restart", "reboot",
    "log", "sign", "check", "read", "compute", "calculate", "in", "on", "put", "change", "enable", "disable", "connect",
    "disconnect", "download", "upload", "share", "record", "screenshot", "capture", "navigate", "back", "reopen",
    "bookmark", "translate", "define", "remind", "schedule", "book", "order", "fill", "clear", "empty", "sort", "filter",
    "print", "install", "uninstall", "update", "upgrade", "edit", "draw", "insert", "format", "highlight", "bold", "italic",
    "underline", "jump", "take", "bring", "focus", "toggle", "dim", "brighten", "brightness", "accept", "decline",
    "answer", "join", "leave", "dismiss", "snooze", "like", "subscribe", "follow", "watch", "listen", "shuffle", "repeat",
    "loop", "full", "fullscreen", "exit", "up", "down", "left", "right", "home", "end", "page", "tab", "window", "pin",
    "unpin", "split", "dock", "empty", "rewind", "fast", "seek", "louder", "quieter", "silence",
    "draft", "compose", "note", "jot", "tell", "ask", "summarize", "summarise", "explain", "draw", "design", "align",
    "resize", "crop", "rotate", "flip", "duplicate", "group", "ungroup", "export", "import", "attach", "mark", "archive",
    "star", "label", "invite", "post", "tweet", "publish", "comment", "respond", "fix", "change", "convert", "plan",
    "help", "browse", "visit", "load", "watch", "stream", "chat", "ping", "dm", "whatsapp", "drag", "drop", "double",
    "right", "hover", "minimise", "type", "spell", "dictate", "list", "count", "measure", "compare", "generate",
    "elaborate", "expand", "enlarge", "shrink", "extend", "shorten", "lengthen", "rewrite", "rephrase", "improve", "polish",
    "center", "centre", "fit", "stretch", "color", "colour", "paint", "sketch", "apply", "adjust", "tweak", "swap", "replace",
    "arrange", "distribute", "unlock", "continue", "retry", "proceed", "submit", "confirm", "approve", "reject", "finish",
    "complete", "clean", "wipe", "erase", "outline", "animate", "preview", "present", "hit", "push", "escape", "esc", "return",
];

/// A command of one word must be one of these ("Stop.", "Undo."); other lone words ("Go.", "Right?",
/// "Like.") are chatter far more often than commands.
const SINGLE: &[&str] = &["stop", "pause", "play", "resume", "next", "previous", "skip", "mute", "unmute", "undo", "redo", "copy",
    "paste", "cut", "save", "refresh", "reload", "back", "enter", "escape", "esc", "screenshot", "minimize", "minimise", "maximize",
    "maximise", "restore", "compose", "send", "close", "print", "submit", "continue", "retry", "fullscreen", "zoom", "shuffle", "help"];

/// Field values said while filling something in: "subject to be hello", "body could be welcome to
/// the team", "title is Q3 report" -> "set the subject to hello".
fn field_value(w: &[&str]) -> Option<String> {
    const FIELDS: &[&str] = &["subject", "body", "title", "heading", "caption", "description", "message", "text", "name", "recipient",
        "to", "cc", "bcc", "label", "tagline", "headline", "bio", "status", "comment", "reply", "note", "email", "mail", "content"];
    const LINKS: &[&[&str]] = &[&["to", "be"], &["should", "be"], &["could", "be"], &["would", "be"], &["will", "be"], &["must", "be"],
        &["can", "be"], &["is"], &["as"], &["has"], &["equals"], &["says"], &["should", "say"], &["to", "say"]];
    let w = if w.first() == Some(&"the") { &w[1..] } else { w };
    let field = *w.first()?;
    if !FIELDS.contains(&field) || w.len() < 3 || w.len() > 24 {
        return None;
    }
    // "the subject of the email to be hello"
    let mut i = 1;
    if w.get(1) == Some(&"of") {
        i = w.iter().position(|x| LINKS.iter().any(|l| l[0] == *x)).unwrap_or(w.len());
    }
    let link = LINKS.iter().find(|l| w.len() > i + l.len() && w[i..i + l.len()] == l[..])?;
    let value = w[i + link.len()..].join(" ");
    (!value.is_empty()).then(|| format!("set the {field} to {value}"))
}

/// Words speech-to-text often gets wrong in commands, fixed ("charge gpt" -> "chatgpt",
/// "align the status quo" -> "align the status bar"). `front` is the app in front ("ChatGPT"):
/// "new chart" means "new chat" in a chat app.
pub fn fix_heard(cmd: &str, front: &str) -> String {
    let mut t = format!(" {} ", cmd.trim());
    const SAME: &[(&str, &str)] = &[
        (" charge gpt ", " chatgpt "), (" charged gpt ", " chatgpt "), (" chargegpt ", " chatgpt "), (" chad gpt ", " chatgpt "),
        (" chat gbt ", " chatgpt "), (" chat gpd ", " chatgpt "), (" chargipity ", " chatgpt "), (" chat gpt ", " chatgpt "),
        (" jet gpt ", " chatgpt "), (" chad gbt ", " chatgpt "), (" charge gbt ", " chatgpt "), (" chargpt ", " chatgpt "),
        (" status quo ", " status bar "), (" shades bar ", " status bar "), (" shed spar ", " status bar "), (" shed bar ", " status bar "),
        (" states bar ", " status bar "), (" stated bar ", " status bar "), (" status par ", " status bar "), (" statusbar ", " status bar "),
        (" status spar ", " status bar "), (" sheds bar ", " status bar "), (" stage bar ", " status bar "),
        (" fig ma ", " figma "), (" figure ma ", " figma "), (" sigma file ", " figma file "), (" pigma ", " figma "),
        (" g mail ", " gmail "), (" jeemail ", " gmail "),
        // Heard in real use (diary): "make this video full script", "open crow", "book mover tickets".
        (" full script ", " full screen "), (" full scream ", " full screen "), (" full skin ", " full screen "),
        (" open crow ", " open chrome "), (" open crome ", " open chrome "), (" open crom ", " open chrome "),
        (" mover tickets ", " movie tickets "), (" mover ticket ", " movie ticket "),
    ];
    for (a, b) in SAME {
        while let Some(i) = t.find(a) {
            t.replace_range(i..i + a.len(), b);
        }
    }
    // "I'll end it to the top" / "a line that to the left": "align ... to the <side>".
    for lead in [" i'll end ", " i'll and ", " a line ", " allign ", " i line ", " aline "] {
        if t.starts_with(lead) && [" top ", " bottom ", " left ", " right ", " center ", " centre ", " middle "].iter().any(|x| t.ends_with(x)) {
            t = format!(" align {}", &t[lead.len()..]);
        }
    }
    let f = front.to_lowercase();
    let chat_app = ["chatgpt", "claude", "copilot", "gemini", "whatsapp", "teams", "slack", "discord", "telegram", "messenger", "perplexity", "chat"]
        .iter().any(|a| f.contains(a));
    if chat_app {
        for (a, b) in [(" new chart ", " new chat "), (" new charts ", " new chat "), (" neochart ", " new chat "), (" the chart ", " the chat ")] {
            t = t.replace(a, b);
        }
    }
    t.trim().to_string()
}

/// Hindi / Hinglish command endings as Whisper writes them, and the English verb they mean
/// ("Gmail kholo" -> "open gmail", "volume badhao" -> "volume up").
const HINGLISH: &[(&str, &str)] = &[
    ("kholo", "open"), ("kholiye", "open"), ("colo", "open"), ("kolo", "open"), ("khulo", "open"), ("kholdo", "open"), ("khol do", "open"), ("open karo", "open"), ("open kar do", "open"),
    ("band karo", "close"), ("band kar do", "close"), ("bandh karo", "close"), ("close karo", "close"),
    ("chalao", "play"), ("chala do", "play"), ("bajao", "play"), ("baja do", "play"), ("play karo", "play"), ("laga do", "play"),
    ("search karo", "search"), ("search kar do", "search"), ("dhundo", "search"), ("dhoondo", "search"), ("khojo", "search"),
    ("bhejo", "send"), ("bhej do", "send"), ("send karo", "send"), ("likho", "write"), ("likh do", "write"), ("type karo", "type"),
    ("dikhao", "show"), ("dikha do", "show"), ("hatao", "remove"), ("delete karo", "delete"), ("save karo", "save"),
    ("draft karo", "draft"), ("call karo", "call"), ("message karo", "message"),
];

/// "Gmail kholo" -> "open gmail"; "volume badhao" -> "volume up". None if it is not Hinglish.
fn from_hinglish(words: &[&str]) -> Option<String> {
    let s = words.join(" ");
    match s.as_str() {
        x if x.starts_with("volume") && (x.ends_with("badhao") || x.ends_with("badha do") || x.ends_with("tez karo")) => return Some("volume up".into()),
        x if x.starts_with("volume") && (x.ends_with("ghatao") || x.ends_with("kam karo") || x.ends_with("kam kar do")) => return Some("volume down".into()),
        _ => {}
    }
    for (end, verb) in HINGLISH {
        if let Some(obj) = s.strip_suffix(end) {
            let obj = obj.trim().trim_end_matches(" ko").trim_end_matches(" pe").trim_end_matches(" par").trim();
            if !obj.is_empty() && obj.split(' ').count() <= 8 {
                return Some(format!("{verb} {obj}"));
            }
        }
    }
    None
}

fn strip_lead<'a>(mut w: &'a [&'a str]) -> &'a [&'a str] {
    loop {
        if let Some(f) = w.first() {
            if LEAD.contains(f) {
                w = &w[1..];
                continue;
            }
        }
        if let Some(p) = ASK.iter().find(|p| w.len() > p.len() && w[..p.len()] == p[..]) {
            w = &w[p.len()..];
            continue;
        }
        return w;
    }
}

/// Does this sentence sound like a command for the computer (always-on mode)?
/// Short, starts with an action word after fillers ("could you please open Spotify").
pub fn looks_like_command(text: &str) -> Option<String> {
    let n = norm(text);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    let w = strip_lead(&words);
    if w.is_empty() || w.len() > 24 {
        return None;
    }
    if let Some(h) = from_hinglish(w) {
        return Some(h);
    }
    if let Some(f) = field_value(w) {
        return Some(f);
    }
    let first = w[0];
    // Chatter that starts like a command: "Go.", "Right?", "Open, yes.", "Like a dick sister".
    if w.len() == 1 && !SINGLE.contains(&first) {
        return None;
    }
    if w.len() == 1 && text.trim_end().ends_with('?') {
        return None;
    }
    if w.len() == 2 && ["yes", "no", "okay", "ok", "yeah", "please", "right", "sure"].contains(&w[1]) {
        return None;
    }
    const LIKE_WHAT: &[&str] = &["this", "the", "it", "that", "video", "post", "song", "photo", "tweet", "comment", "reel", "page", "track"];
    if first == "like" && !w.get(1).is_some_and(|x| LIKE_WHAT.contains(x)) {
        return None;
    }
    const DIR_NEXT: &[&str] = &["click", "clicking", "arrow", "key", "half", "side", "corner", "a", "by", "little", "bit", "more", "twice", "once", "one", "two", "three", "to", "on", "of"];
    if ["right", "left", "up", "down"].contains(&first) && !w.get(1).is_some_and(|x| DIR_NEXT.contains(x)) {
        return None;
    }
    // A question about the screen ("How many views does it have?", "What's the weather?").
    // Whisper ends questions with "?"; chatter questions are rarer than chatter statements.
    const QUESTION: &[&str] = &["how", "what", "what's", "whats", "which", "who", "who's", "when", "where", "is", "are", "does", "do", "did", "was", "were"];
    // Only questions that point at the screen: "What time is the meeting?" is chatter.
    const SCREEN: &[&str] = &["this", "that", "it", "here", "screen", "page", "tab", "video", "window", "views", "these", "those", "shown", "showing", "visible", "says", "say"];
    if QUESTION.contains(&first) && text.trim_end().ends_with('?') && (3..=20).contains(&w.len()) && w.iter().any(|x| SCREEN.contains(x)) {
        return Some(w.join(" "));
    }
    if !VERBS.contains(&first) {
        return None;
    }
    // "in" / "on" only as "in Calculator, ..." style targets with a verb soon after.
    if (first == "in" || first == "on") && !w.iter().skip(1).take(4).any(|x| VERBS.contains(x) && *x != "in" && *x != "on") {
        return None;
    }
    Some(w.join(" "))
}

/// The wake word must open the sentence, optionally after a greeting ("hey bungee, ...").
pub fn parse_wake(text: &str) -> Heard {
    let n = norm(text);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    let skip = match words.first() {
        Some(&("hey" | "ok" | "okay" | "hi" | "yo" | "hello")) => 1,
        _ => 0,
    };
    for (i, w) in words.iter().enumerate().skip(skip).take(1) {
        let w = w.trim_end_matches("'s").trim_end_matches('.');
        let is_wake = WAKE.contains(&w) || (i + 1 < words.len() && w == "bungee" && words[i + 1] == "jump");
        if is_wake {
            let mut rest = i + 1;
            if words.get(rest) == Some(&"jump") {
                rest += 1;
            }
            // "Bungee. Bungee." -> wake only.
            while words.get(rest).is_some_and(|w| WAKE.contains(&w.trim_end_matches("'s"))) {
                rest += 1;
            }
            let tail = &words[rest..];
            let cmd = strip_lead(tail).join(" ");
            return if cmd.is_empty() { Heard::WakeOnly } else { Heard::Command(cmd) };
        }
    }
    Heard::Other(n)
}

/// Wake word first; in always-on mode, anything that sounds like a command.
pub fn classify(text: &str, mode: WakeMode) -> Heard {
    match parse_wake(text) {
        Heard::Other(n) if mode == WakeMode::Always => match looks_like_command(text) {
            Some(c) => Heard::Command(c),
            None => Heard::Other(n),
        },
        h => h,
    }
}

/// Whisper's usual output on noise or silence.
pub fn is_noise(text: &str) -> bool {
    let n = norm(text);
    n.is_empty()
        || text.contains('[') && text.contains(']') && n.split(' ').count() <= 3
        || text.trim_start().starts_with('(') && text.trim_end().ends_with(')')
        || text.trim_start().starts_with('*') && text.trim_end().ends_with('*')
        || ["thank you", "thanks for watching", "thank you for watching", "you", "bye", "so", "okay", "uh", "um", "hmm", "oh",
            "please subscribe", "subtitles by the amara org community", "thank you very much"]
            .contains(&n.as_str())
}

/// Sentences Whisper makes up from noise, music or nothing at all: the ends of the videos it
/// learned from ("Thank you.", "See you next time.", "Link in the description.").
fn made_up_sentence(n: &str) -> bool {
    const WHOLE: &[&str] = &["thank you", "thank you so much", "thank you very much", "thanks", "thanks for watching", "thank you for watching",
        "thank you for listening", "bye", "bye bye", "goodbye", "you", "so", "okay", "oh", "uh", "um", "hmm", "the end", "see you", "see you guys",
        "see you later", "see you soon", "peace", "cheers", "amen", "music", "applause", "laughter", "silence", "ha ha", "haha", "ha ha ha"];
    const PART: &[&str] = &["thanks for watching", "thank you for watching", "see you next time", "see you in the next", "i'll see you", "see you guys",
        "in the description", "to the link to", "please subscribe", "like and subscribe", "don't forget to subscribe",
        "subscribe to my", "subscribe to the channel", "for more information", "subtitles by", "captions by", "transcribed by", "amara org",
        "thank you for your attention", "in the next one", "copyright", "broadcasting corporation", "all rights reserved", "www.", "hit the bell", "thank you so much for watching"];
    let mut n = n.trim();
    // "So, thank you so much." / "And I'll see you next time."
    while let Some(r) = ["so ", "and ", "okay ", "ok ", "oh ", "well ", "alright ", "all right "].iter().find_map(|f| n.strip_prefix(f)) {
        n = r;
    }
    n.is_empty() || WHOLE.contains(&n) || PART.iter().any(|p| n.contains(p)) || n.starts_with("thank you") && n.split(' ').count() <= 6
}

/// "Zoom. See you next time." -> "Zoom.": leave out the made-up sentences. Empty when nothing
/// else was heard.
pub fn drop_made_up(text: &str) -> String {
    let mut out: Vec<&str> = vec![];
    let mut start = 0;
    let b = text.as_bytes();
    for (i, c) in text.char_indices() {
        let end = matches!(c, '.' | '!' | '?') && (i + 1 >= b.len() || b[i + 1] == b' ');
        if end || i + c.len_utf8() >= text.len() {
            let piece = &text[start..i + c.len_utf8()];
            if !made_up_sentence(&norm(piece)) {
                out.push(piece.trim());
            }
            start = i + c.len_utf8();
        }
    }
    out.join(" ")
}

/// Noise read as words copies the prompt's hints ("Set volume to 30.", "Open Swigy.") or says one
/// short sentence twice ("Click. Click."), and has a word the model all but made up (`min_p`).
pub fn made_up_reading(text: &str, prompt: &str, min_p: f32) -> bool {
    if min_p >= 0.1 {
        return false;
    }
    let n = norm(text);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return true;
    }
    // "click click", "set volume set volume"
    let half = words.len() / 2;
    let twice = words.len() % 2 == 0 && half <= 3 && words[..half] == words[half..];
    // Nearly every word is one of the prompt's (allowing one wrong letter): a copy of the hints.
    let hints: std::collections::HashSet<String> = norm(prompt).split(' ').map(String::from).collect();
    let near = |w: &str| hints.contains(w) || w.len() >= 4 && hints.iter().any(|h| h.len() + 1 >= w.len() && w.len() + 1 >= h.len() && edit1(w, h));
    let hits = words.iter().filter(|w| near(w)).count();
    let copied = words.len() <= 14 && hits * 4 >= words.len() * 3;
    twice || copied
}

/// Are `a` and `b` at most one edit (insert, delete, change) apart?
fn edit1(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (s, l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if l.len() - s.len() > 1 {
        return false;
    }
    let i = s.iter().zip(&l).take_while(|(x, y)| x == y).count();
    if s.len() == l.len() {
        s[i..].iter().skip(1).eq(l[i..].iter().skip(1))
    } else {
        s[i..] == l[i + 1..]
    }
}

/// Whisper opens a sentence in lower case when it takes the sound for the middle of one
/// ("and search bar.", "on top of the page."): with a low score, that is noise read as words.
pub fn noise_fragment(text: &str, conf: f32) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    let lower = first.chars().any(|c| c.is_alphabetic()) && first.chars().all(|c| !c.is_uppercase());
    lower && conf < 0.6
}

/// A run of dotted numbers ("0.1.0", "1.0.0.1.0.1"): what Whisper loops on once a version or
/// address was in its prompt. Nobody says a command that way.
fn dotted_number(s: &str) -> bool {
    let s = s.trim_end_matches(['.', ',', '?', '!', ';', ':']);
    s.matches('.').count() >= 2 && s.chars().all(|c| c.is_ascii_digit() || c == '.') && s.chars().any(|c| c.is_ascii_digit())
}

/// "Open Chrome-0.1.0-1.0.0.1.0.1" -> "Open Chrome": leave out dotted-number runs, alone or
/// hyphened onto a word.
pub fn drop_number_runs(text: &str) -> String {
    let mut out: Vec<String> = vec![];
    for tok in text.split_whitespace() {
        if !tok.chars().any(|c| c.is_ascii_digit()) {
            out.push(tok.to_string());
            continue;
        }
        let kept: Vec<&str> = tok.split('-').filter(|p| !dotted_number(p)).collect();
        let t = kept.join("-");
        if !t.trim_matches(['-', '.', ',']).is_empty() {
            out.push(t);
        }
    }
    out.join(" ")
}

/// One item of the hearing context (a window title, a button's name, an earlier request) with
/// what would mislead Whisper left out: words with digits ("bungeejump-0.1.0-win64": it then
/// hears numbers everywhere), paths and file extensions. None when nothing is left.
pub fn context_item(s: &str) -> Option<String> {
    let mut words = vec![];
    for w in s.split_whitespace() {
        if w.chars().any(|c| c.is_ascii_digit() || matches!(c, '_' | '\\' | '/' | '=' | '#' | '%')) {
            continue;
        }
        let mut w = w;
        if let Some((stem, ext)) = w.rsplit_once('.') {
            if !stem.is_empty() && (2..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_lowercase()) {
                w = stem;
            }
        }
        words.push(w);
    }
    let t = words.join(" ");
    let t = t.trim_matches(|c: char| !c.is_alphanumeric());
    (t.chars().filter(|c| c.is_alphabetic()).count() >= 2).then(|| t.to_string())
}

/// "Stop. Stop. Stop. Stop." -> "Stop. Stop." (decoding loops repeat a phrase many times).
pub fn collapse_repeats(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    for n in 1..=4usize {
        if words.len() < n * 3 {
            break;
        }
        // Find a phrase of n words repeated 3+ times back to back; keep two copies.
        let mut i = 0;
        while i + n * 3 <= words.len() {
            let ph = &words[i..i + n];
            let mut k = 1;
            while i + (k + 1) * n <= words.len() && words[i + k * n..i + (k + 1) * n] == *ph {
                k += 1;
            }
            if k >= 3 {
                let mut out: Vec<&str> = words[..i + 2 * n].to_vec();
                out.extend_from_slice(&words[i + k * n..]);
                return collapse_repeats(&out.join(" "));
            }
            i += 1;
        }
    }
    words.join(" ")
}

/// Byte offset just past a leading "(hey) Bungee," in `text`, or 0.
fn wake_span(text: &str) -> usize {
    let mut end = 0;
    let mut words = 0;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            continue;
        }
        let w = text[end..i].trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if !w.is_empty() {
            words += 1;
            if WAKE.contains(&w.as_str()) {
                return i;
            }
            if words > 1 || !["hey", "ok", "okay", "hi", "hello", "yo"].contains(&w.as_str()) {
                return 0;
            }
        }
        end = i;
    }
    0
}

/// Text for comparing two readings: normalized, wake-word spellings unified.
fn canonical(text: &str) -> String {
    norm(text).split(' ').map(|w| if WAKE.contains(&w.trim_end_matches("'s")) { "bungee" } else { w }).collect::<Vec<_>>().join(" ")
}

/// One decode.
#[derive(Debug, Clone)]
pub struct Recog {
    pub text: String,
    /// Mean probability of the text tokens (0..1): how sure Whisper is about the words.
    pub conf: f32,
    /// Lowest token probability: one badly-heard word shows up here.
    pub min_p: f32,
    pub no_speech: f32,
    /// Words Whisper was unsure of (lowest token probability under [`UNSURE_P`]), surest last:
    /// the planner reads them as possibly misheard.
    pub unsure: Vec<String>,
}

/// A word whose least likely token is below this is reported as unsure.
pub const UNSURE_P: f32 = 0.5;

/// Words of `text` whose weakest token (from `toks`: start offset, probability) is below
/// [`UNSURE_P`], weakest first, at most 4; words before byte `skip_to` (the wake word) are left out.
fn unsure_words(text: &str, toks: &[(usize, f32)], skip_to: usize) -> Vec<String> {
    let mut words: Vec<(usize, usize, f32)> = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(a)) => {
                words.push((a, i, 1.0));
                start = None;
            }
            _ => {}
        }
    }
    for &(o, p) in toks {
        // A token's piece usually starts with the space before its word.
        if let Some(w) = words.iter_mut().find(|w| w.1 > o) {
            w.2 = w.2.min(p);
        }
    }
    let mut out: Vec<(f32, String)> = words
        .iter()
        .filter(|w| w.0 >= skip_to && w.2 < UNSURE_P)
        .map(|w| (w.2, text[w.0..w.1].trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()))
        .filter(|(_, w)| !w.is_empty())
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut v: Vec<String> = Vec::new();
    for (_, w) in out {
        if !v.contains(&w) && v.len() < 4 {
            v.push(w);
        }
    }
    v
}

/// Words in `best` that the other reading `other` does not have (the two decodes disagree there).
fn differing_words(best: &str, other: &str) -> Vec<String> {
    let o: Vec<String> = canonical(other).split(' ').map(String::from).collect();
    canonical(best).split(' ').filter(|w| !w.is_empty() && *w != "bungee" && !o.iter().any(|x| x == w)).map(String::from).take(4).collect()
}

pub struct Transcriber {
    ctx: WhisperContext,
    state: WhisperState,
    threads: i32,
    /// Spelling hints (app names etc.) given to Whisper as its "previous text".
    pub prompt: String,
    pub gpu: bool,
    multilingual: bool,
    language: String,
}

/// Fails when the system cannot commit enough memory to load `model` (model size + ~1.2 GB of buffers).
fn check_memory(model: &Path) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut m).is_ok() {
            let size = std::fs::metadata(model).map(|f| f.len()).unwrap_or(0);
            let need = size + 1_200 * 1024 * 1024;
            if m.ullAvailPageFile < need {
                let gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
                return Err(anyhow!(
                    "not enough free memory for speech recognition ({:.1} GB free, needs about {:.1} GB): close other apps or other bungeejump copies, then restart",
                    gb(m.ullAvailPageFile),
                    gb(need)
                ));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Physical memory (hw.memsize) is the limit that matters on a Mac: it compresses and swaps
        // rather than refusing to commit, so only refuse when the model cannot fit at all.
        extern "C" {
            fn sysctlbyname(name: *const std::ffi::c_char, old: *mut std::ffi::c_void, oldlen: *mut usize, new: *const std::ffi::c_void, newlen: usize) -> i32;
        }
        let mut mem: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let ok = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), &mut mem as *mut u64 as *mut _, &mut len, std::ptr::null(), 0) } == 0;
        let size = std::fs::metadata(model).map(|f| f.len()).unwrap_or(0);
        let need = size + 1_200 * 1024 * 1024;
        if ok && mem > 0 && mem < need {
            let gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
            return Err(anyhow!("this Mac has {:.1} GB of memory; the speech model needs about {:.1} GB: use a smaller model (ggml-base.en.bin)", gb(mem), gb(need)));
        }
    }
    let _ = model;
    Ok(())
}

/// The Whisper prompt: the spelling hints, then the moment's context last (the end of the
/// "previous text" weighs most). The context is cut to keep the prompt within Whisper's limit.
pub fn with_context(base: &str, ctx: &str) -> String {
    let ctx = drop_number_runs(ctx.trim());
    let ctx = ctx.as_str();
    if ctx.is_empty() {
        return base.to_string();
    }
    let mut c: String = ctx.chars().take(MAX_CONTEXT).collect();
    if c.len() < ctx.len() {
        if let Some(i) = c.rfind([',', '.', ' ']) {
            c.truncate(i);
        }
        let keep = c.trim_end_matches([',', ' ', ';', ':']).len();
        c.truncate(keep);
    }
    format!("{base} {c}")
}

/// Characters of screen context given to Whisper (its prompt holds about 224 tokens in all).
pub const MAX_CONTEXT: usize = 360;

pub const DEFAULT_PROMPT: &str = "Open Gmail in Chrome. Draft an email to Amma. Open Claude. Open ChatGPT and start a new chat. Open Figma, add a status bar and align it to the top. Close the tab. Play Arijit Singh songs on YouTube. Send hi on WhatsApp. Set volume to 30. Open Swiggy, Zomato, Notion, Spotify, Paint.";

impl Transcriber {
    pub fn load(model: &Path, gpu: bool) -> Result<Transcriber> {
        // whisper.cpp aborts the whole process when an allocation fails: check first and fail politely.
        check_memory(model)?;
        whisper_rs::install_logging_hooks();
        let mut p = WhisperContextParameters::default();
        p.use_gpu(gpu);
        p.flash_attn(gpu);
        let ctx = WhisperContext::new_with_params(model, p).map_err(|e| anyhow!("load Whisper model {}: {e}", model.display()))?;
        let state = ctx.create_state().map_err(|e| anyhow!("Whisper state: {e}"))?;
        let threads = if gpu { 4 } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8) as i32 };
        let name = model.file_name().and_then(|n| n.to_str()).unwrap_or("");
        Ok(Transcriber { ctx, state, threads, prompt: DEFAULT_PROMPT.into(), gpu, multilingual: !name.contains(".en"), language: "en".into() })
    }

    /// "en" (default), "auto" or a Whisper language code. English-only models stay English.
    pub fn set_language(&mut self, lang: &str) {
        let l = lang.trim().to_lowercase();
        self.language = if self.multilingual && !l.is_empty() { l } else { "en".into() };
    }

    /// Transcribe 16 kHz mono f32 audio. `beam`: slower, more careful decode (used to double-check).
    pub fn transcribe(&mut self, audio: &[f32], beam: bool) -> Result<Recog> {
        let mut params = if beam {
            FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 })
        } else {
            FullParams::new(SamplingStrategy::Greedy { best_of: 1 })
        };
        params.set_n_threads(self.threads);
        params.set_language(Some(self.language.as_str()));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_single_segment(true);
        params.set_no_timestamps(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_temperature_inc(0.0); // no slow fallback re-decodes
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        if !self.prompt.is_empty() {
            params.set_initial_prompt(&self.prompt);
        }
        // Whisper needs at least 1 s; pad short commands with silence.
        let mut buf;
        let data = if audio.len() < RATE + RATE / 10 {
            buf = audio.to_vec();
            buf.resize(RATE + RATE / 10, 0.0);
            &buf[..]
        } else {
            audio
        };
        // The encoder normally covers a fixed 30 s window (1500 positions, 50 per second). For a
        // short command, encode only the audio we have (plus margin): several times less work.
        // On the GPU the full window costs ~50 ms more and is more robust (the large model tends to
        // loop on very short clips with a cut window), so it is only used on the CPU.
        let reduce = std::env::var("BJ_VOICE_CTX_MIN").is_ok() || (!self.gpu && std::env::var("BJ_VOICE_FULL_CTX").is_err());
        if reduce {
            let secs = data.len() as f32 / RATE as f32;
            let margin: f32 = std::env::var("BJ_VOICE_CTX_MARGIN").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let floor = if self.multilingual { 512 } else { 384 };
            let min_ctx: i32 = std::env::var("BJ_VOICE_CTX_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(floor);
            let ctx = ((((secs + margin) * 50.0) as i32 + 63) / 64) * 64;
            params.set_audio_ctx(ctx.clamp(min_ctx, 1500));
        }
        // A spoken command is a few words: cap the output so a decoding loop cannot run on.
        let secs = audio.len() as f32 / RATE as f32;
        params.set_max_tokens((secs * 8.0) as i32 + 12);
        self.state.full(params, data).map_err(|e| anyhow!("Whisper: {e}"))?;
        let eot = self.ctx.token_eot();
        let mut text = String::new();
        let mut nsp = 0.0f32;
        // (start offset in the text, probability) per word piece.
        let mut toks: Vec<(usize, f32)> = Vec::new();
        for seg in self.state.as_iter() {
            nsp = nsp.max(seg.no_speech_probability());
            for i in 0..seg.n_tokens() {
                if let Some(tok) = seg.get_token(i) {
                    if tok.token_id() >= eot {
                        continue; // special tokens
                    }
                    let piece = tok.to_str_lossy().map(|c| c.into_owned()).unwrap_or_default();
                    toks.push((text.len(), tok.token_probability()));
                    text.push_str(&piece);
                }
            }
        }
        // The made-up wake word "Bungee" is always an unlikely token; leave it out of the score.
        let skip_to = wake_span(&text);
        let ps: Vec<f32> = toks.iter().filter(|(o, _)| *o >= skip_to).map(|t| t.1).collect();
        let n = ps.len();
        let conf = if n == 0 { 0.0 } else { ps.iter().sum::<f32>() / n as f32 };
        let min_p = ps.iter().copied().fold(1.0f32, f32::min);
        let mut unsure = unsure_words(&text, &toks, skip_to);
        unsure.retain(|w| !w.split('-').any(dotted_number));
        Ok(Recog { text: drop_made_up(&collapse_repeats(&drop_number_runs(text.trim()))), conf, min_p: if n == 0 { 0.0 } else { min_p }, no_speech: nsp, unsure })
    }
}

/// How much quieter than the user's usual voice a sentence may be before it counts as someone or
/// something farther away (a TV across the room, people talking behind): such sentences are not
/// taken as commands unless the talk key is held.
pub const FAR_DB: f32 = 14.0;

/// The user's usual speaking level at the microphone, learned from the sentences that were acted on.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserLevel {
    level: f32,
    n: u32,
    last: Option<Instant>,
}

impl UserLevel {
    /// A sentence of the user's (acted on, or said with the talk key held) at this level.
    pub fn heard(&mut self, db: f32) {
        if !(-85.0..0.0).contains(&db) {
            return;
        }
        let now = self.current(Instant::now());
        self.level = match (self.n, now) {
            (0, _) | (_, None) => db,
            (_, Some(l)) => l + (db - l) * 0.25,
        };
        self.n += 1;
        self.last = Some(Instant::now());
    }

    /// The level now: it drifts down 2 dB a minute since the user was last heard, so a user who
    /// moves away from the microphone is not shut out for long.
    fn current(&self, now: Instant) -> Option<f32> {
        let last = self.last?;
        Some(self.level - 2.0 * now.saturating_duration_since(last).as_secs_f32() / 60.0)
    }

    /// True when this level is far below the user's own (after 3 sentences to learn from).
    pub fn far(&self, db: f32) -> bool {
        self.n >= 3 && db > -200.0 && self.current(Instant::now()).is_some_and(|l| db < l - FAR_DB)
    }
}

/// Silero neural voice activity detection (whisper.cpp's port). Unlike a loudness gate it ignores
/// fans, typing, music and traffic, so only speech reaches Whisper.
pub struct Vad {
    ctx: WhisperVadContext,
    /// Recent audio: Silero restarts its memory on every call, so each frame is scored with ~0.3 s
    /// of context before it.
    window: std::collections::VecDeque<f32>,
}

impl Vad {
    pub fn load(model: &Path) -> Result<Vad> {
        let mut p = WhisperVadContextParams::new();
        p.set_n_threads(1);
        p.set_use_gpu(false);
        let path = model.to_str().ok_or_else(|| anyhow!("VAD model path is not UTF-8"))?;
        let ctx = WhisperVadContext::new(path, p).map_err(|e| anyhow!("load VAD model {}: {e}", model.display()))?;
        Ok(Vad { ctx, window: Default::default() })
    }

    /// Speech probability of this 32 ms frame (512 samples at 16 kHz).
    pub fn frame(&mut self, frame: &[f32]) -> f32 {
        self.window.extend(frame.iter());
        while self.window.len() > FRAME * 10 {
            self.window.pop_front();
        }
        let buf: Vec<f32> = self.window.iter().copied().collect();
        if self.ctx.detect_speech(&buf).is_err() {
            return 0.0;
        }
        self.ctx.probabilities().last().copied().unwrap_or(0.0)
    }
}

/// An utterance cut from the microphone stream.
pub struct Utterance {
    pub audio: Vec<f32>,
    /// When the speaker stopped talking (end of speech, before the silence wait).
    pub ended: Instant,
    /// When the segmenter decided the utterance was over.
    pub cut: Instant,
    /// How much of it the detector judged to be speech.
    pub speech_ms: u32,
    /// Whether the computer's speakers were playing meanwhile (see [`echo`]).
    pub speakers: echo::Speakers,
    /// Loudest part of the speech (dB full scale, smoothed over ~0.1 s).
    pub level_db: f32,
}

impl Utterance {
    /// When it started: its audio ends ~150 ms after the last speech.
    pub fn started(&self) -> Instant {
        let dur = Duration::from_millis((self.audio.len() * 1000 / RATE) as u64);
        (self.ended + Duration::from_millis(150)).checked_sub(dur).unwrap_or(self.ended)
    }
}

#[derive(Clone)]
pub struct VadConfig {
    /// Silence that ends an utterance.
    pub silence_ms: u32,
    /// Energy detector only: speech is this many dB above the noise floor.
    pub margin_db: f32,
    pub max_ms: u32,
    pub min_ms: u32,
    /// Silero: speech starts above this probability and continues above `threshold - 0.15`.
    pub threshold: f32,
    /// Take steady room noise out (RNNoise) before the speech detector listens.
    pub denoise: bool,
    /// Give Whisper the cleaned sound too (else the microphone's own sound).
    pub clean_asr: bool,
    /// Silero: a sentence starts only this many dB above the room's usual level (the median of
    /// the last few seconds outside sentences), so far-off voices (a TV, people across the room)
    /// do not open one. 0 turns the check off.
    pub snr_db: f32,
    /// Silero: inside a sentence, sound this many dB below the speaker's own loudest part counts as
    /// silence, so quieter voices behind the user do not keep the sentence going. 0 turns it off.
    pub drop_db: f32,
    /// Silero: a voice this many dB louder than the sentence so far, after half a second of it,
    /// starts the sentence over (the user speaking over quieter talk).
    pub restart_db: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        let silence_ms = std::env::var("BJ_VOICE_SILENCE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
        let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok());
        VadConfig {
            silence_ms,
            margin_db: 10.0,
            max_ms: 12_000,
            min_ms: 250,
            threshold: env("BJ_VOICE_VAD_THR").unwrap_or(0.5),
            denoise: env("BJ_VOICE_DENOISE").is_none_or(|v| v != 0.0),
            clean_asr: env("BJ_VOICE_CLEAN_ASR").is_some_and(|v| v != 0.0),
            snr_db: env("BJ_VOICE_SNR_DB").unwrap_or(10.0),
            drop_db: env("BJ_VOICE_DROP_DB").unwrap_or(10.0),
            restart_db: env("BJ_VOICE_RESTART_DB").unwrap_or(6.0),
        }
    }
}

/// Cuts the microphone stream into utterances. Uses Silero when given, else an adaptive energy gate.
pub struct Segmenter {
    cfg: VadConfig,
    vad: Option<Vad>,
    floor_db: f32,
    denoiser: Option<denoise::Denoiser>,
    /// Microphone samples not yet scored, and the same samples cleaned (same length when the
    /// denoiser is off; it lags by under 10 ms when on).
    raw: Vec<f32>,
    pending: Vec<f32>,
    /// Levels (dB) of recent frames outside sentences: the room's usual level is their median.
    recent_db: std::collections::VecDeque<f32>,
    /// The loudest part of the sentence in progress (dB, smoothed over 3 frames).
    peak_db: f32,
    last3: [f32; 3],
    /// Where a much louder voice (the user) began inside a sentence that quieter talk had opened:
    /// the sentence is cut to start there.
    restart: Option<usize>,
    preroll: std::collections::VecDeque<f32>,
    current: Option<Vec<f32>>,
    speech_run: u32,
    silence_run: u32,
    speech_frames: u32,
    last_speech: Instant,
    /// Most recent frame level, for the meter.
    pub level_db: f32,
    /// Most recent speech probability (Silero) or 0/1 (energy).
    pub prob: f32,
    /// Push-to-talk: while set, pauses do not end the sentence (letting go of the key does, via
    /// [`Segmenter::cut`]).
    pub hold: bool,
}

impl Segmenter {
    pub fn new(cfg: VadConfig, vad: Option<Vad>) -> Segmenter {
        let denoiser = cfg.denoise.then(denoise::Denoiser::default);
        Segmenter {
            cfg,
            vad,
            floor_db: -60.0,
            denoiser,
            raw: Vec::new(),
            pending: Vec::new(),
            recent_db: Default::default(),
            peak_db: -90.0,
            last3: [-90.0; 3],
            restart: None,
            preroll: Default::default(),
            current: None,
            speech_run: 0,
            silence_run: 0,
            speech_frames: 0,
            last_speech: Instant::now(),
            level_db: -90.0,
            prob: 0.0,
            hold: false,
        }
    }

    pub fn in_speech(&self) -> bool {
        self.current.is_some()
    }

    /// End the sentence in progress now (the talk key was let go). None if nothing was said.
    pub fn cut(&mut self) -> Option<Utterance> {
        let mut audio = self.current.take()?;
        if let Some(r) = self.restart.take() {
            audio.drain(..r.min(audio.len()));
        }
        let keep = (self.silence_run as usize * FRAME).saturating_sub(RATE * 15 / 100);
        audio.truncate(audio.len() - keep.min(audio.len()));
        self.speech_run = 0;
        self.silence_run = 0;
        let speech_ms = self.speech_frames * FRAME_MS;
        ((audio.len() * 1000 / RATE) as u32 >= self.cfg.min_ms && speech_ms >= 160).then(|| Utterance { audio, ended: self.last_speech, cut: Instant::now(), speech_ms, speakers: Default::default(), level_db: self.peak_db })
    }

    /// The utterance heard so far (while in speech), for live captions.
    pub fn partial(&self) -> Option<&[f32]> {
        self.current.as_deref()
    }

    pub fn neural(&self) -> bool {
        self.vad.is_some()
    }

    /// Feed 16 kHz samples; returns finished utterances.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Utterance> {
        let mut out = Vec::new();
        self.raw.extend_from_slice(samples);
        match &mut self.denoiser {
            Some(d) => self.pending.extend(d.push(samples).0),
            None => self.pending.extend_from_slice(samples),
        }
        let mut off = 0;
        while self.pending.len() - off >= FRAME {
            let frame: Vec<f32> = self.pending[off..off + FRAME].to_vec();
            // What Whisper gets: the cleaned frame, or the microphone's own sound at the same place.
            let keep: Vec<f32> = if self.cfg.clean_asr || self.denoiser.is_none() { frame.clone() } else { self.raw[off..off + FRAME].to_vec() };
            off += FRAME;
            let rms = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
            let db = 20.0 * rms.max(1e-9).log10();
            self.level_db = db;
            let active = self.current.is_some();
            let speech = match &mut self.vad {
                Some(v) => {
                    let p = v.frame(&frame);
                    self.prob = p;
                    let thr = if active { self.cfg.threshold - 0.15 } else { self.cfg.threshold };
                    self.last3 = [self.last3[1], self.last3[2], db];
                    let smooth = 10.0 * (self.last3.iter().map(|d| 10f32.powf(d / 10.0)).sum::<f32>() / 3.0).max(1e-12).log10();
                    // Talk key held: the user is speaking on purpose, no level checks.
                    let loud = if self.hold {
                        true
                    } else if active {
                        // A much louder voice after at least half a second of quieter talk: the user
                        // speaking over a TV or other people. Their sentence starts here.
                        let len = self.current.as_ref().map_or(0, |b| b.len());
                        if self.cfg.drop_db > 0.0 && p >= thr && smooth > self.peak_db + self.cfg.restart_db && len >= RATE / 2 {
                            self.restart = Some(len.saturating_sub(FRAME * 2 + RATE / 4));
                            self.peak_db = smooth;
                            self.speech_frames = 1;
                        }
                        // Far quieter than the speaker's own voice: someone else, or the room.
                        self.cfg.drop_db <= 0.0 || db >= self.peak_db - self.cfg.drop_db
                    } else {
                        self.recent_db.push_back(db);
                        while self.recent_db.len() > 125 {
                            self.recent_db.pop_front();
                        }
                        let usual = if self.recent_db.len() < 30 {
                            -90.0
                        } else {
                            let mut v: Vec<f32> = self.recent_db.iter().copied().collect();
                            v.sort_by(|a, b| a.total_cmp(b));
                            v[v.len() / 2]
                        };
                        self.cfg.snr_db <= 0.0 || db >= usual + self.cfg.snr_db
                    };
                    let s = p >= thr && db > -70.0 && loud;
                    if s {
                        self.peak_db = if active { self.peak_db.max(smooth) } else { smooth.max(db - 3.0) };
                    }
                    s
                }
                None => {
                    let s = db > self.floor_db + self.cfg.margin_db && db > -55.0;
                    // The floor follows quiet frames quickly and loud ones very slowly.
                    if !s {
                        let k = if db < self.floor_db { 0.2 } else { 0.02 };
                        self.floor_db += (db - self.floor_db) * k;
                    } else {
                        self.floor_db += (db - self.floor_db) * 0.0005;
                    }
                    self.floor_db = self.floor_db.clamp(-80.0, -25.0);
                    self.prob = if s { 1.0 } else { 0.0 };
                    s
                }
            };
            match &mut self.current {
                None => {
                    self.preroll.extend(keep.iter());
                    while self.preroll.len() > RATE * 3 / 10 {
                        self.preroll.pop_front();
                    }
                    self.speech_run = if speech { self.speech_run + 1 } else { 0 };
                    if self.speech_run >= 2 {
                        self.restart = None;
                        self.current = Some(self.preroll.drain(..).collect());
                        self.silence_run = 0;
                        self.speech_frames = self.speech_run;
                        self.last_speech = Instant::now();
                    }
                }
                Some(buf) => {
                    buf.extend_from_slice(&keep);
                    if speech {
                        self.silence_run = 0;
                        self.speech_frames += 1;
                        self.last_speech = Instant::now();
                    } else {
                        self.silence_run += 1;
                    }
                    let len_ms = (buf.len() * 1000 / RATE) as u32;
                    let max_ms = if self.hold { self.cfg.max_ms.max(30_000) } else { self.cfg.max_ms };
                    if (!self.hold && self.silence_run * FRAME_MS >= self.cfg.silence_ms) || len_ms >= max_ms {
                        let mut audio = self.current.take().unwrap();
                        if let Some(r) = self.restart.take() {
                            audio.drain(..r.min(audio.len()));
                        }
                        // Drop most of the trailing silence (keep 150 ms).
                        let keep = (self.silence_run as usize * FRAME).saturating_sub(RATE * 15 / 100);
                        audio.truncate(audio.len() - keep.min(audio.len()));
                        self.speech_run = 0;
                        let speech_ms = self.speech_frames * FRAME_MS;
                        if (audio.len() * 1000 / RATE) as u32 >= self.cfg.min_ms && speech_ms >= 160 {
                            out.push(Utterance { audio, ended: self.last_speech, cut: Instant::now(), speech_ms, speakers: Default::default(), level_db: self.peak_db });
                        }
                    }
                }
            }
        }
        self.pending.drain(..off);
        self.raw.drain(..off);
        out
    }
}

/// List input devices (for `bj listen --mics`).
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices().map(|d| d.map(|x| x.to_string()).collect()).unwrap_or_default()
}

/// A live microphone feeding 16 kHz mono samples to `tx`. Keep the returned stream alive.
/// `mute` drops input while set (while bungeejump itself is speaking).
/// `lost` is set when the device goes away (unplugged, disabled): reopen to recover.
pub fn open_mic(name: Option<&str>, tx: Sender<Vec<f32>>, mute: Arc<AtomicBool>, lost: Arc<AtomicBool>) -> Result<(cpal::Stream, String)> {
    let host = cpal::default_host();
    let dev = match name {
        Some(n) => {
            let nl = n.to_lowercase();
            host.input_devices()?.find(|d| d.to_string().to_lowercase().contains(&nl)).ok_or_else(|| anyhow!("no microphone matches {n:?}; try `bj listen --mics`"))?
        }
        None => host.default_input_device().ok_or_else(|| anyhow!("no default microphone"))?,
    };
    let label = dev.to_string();
    let sup = dev.default_input_config().context("microphone config")?;
    let cfg = sup.config();
    let ch = cfg.channels as usize;
    let rate = cfg.sample_rate as usize;
    let mut rs = Resampler::new(rate);
    // Windows flags audio glitches (data discontinuity) as errors; audio keeps flowing. Report the
    // first one and then a count at most every 30 s instead of one line per packet.
    let glitches = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_report = Arc::new(Mutex::new(None::<Instant>));
    let err = move |e: cpal::Error| {
        if e.kind() == cpal::ErrorKind::DeviceNotAvailable {
            if !lost.swap(true, Ordering::SeqCst) {
                eprintln!("[voice] the microphone went away: {e}");
            }
            return;
        }
        let n = glitches.fetch_add(1, Ordering::Relaxed) + 1;
        let mut last = last_report.lock().unwrap();
        if last.map_or(true, |t| t.elapsed() > Duration::from_secs(30)) {
            *last = Some(Instant::now());
            eprintln!("[voice] microphone reports glitches ({n} so far, usually harmless): {e}");
        }
    };
    macro_rules! stream {
        ($t:ty, $conv:expr) => {{
            let tx = tx.clone();
            let mute = mute.clone();
            // How many samples a second the device really delivers: dropped packets show up as
            // fewer than its rate, and garble words.
            let (mut got, mut since) = (0usize, None::<Instant>);
            dev.build_input_stream::<$t, _, _>(
                cfg.clone(),
                move |data: &[$t], _| {
                    let t0 = *since.get_or_insert_with(Instant::now);
                    got += data.len() / ch;
                    let secs = t0.elapsed().as_secs_f64();
                    if secs >= 30.0 {
                        let real = got as f64 / secs;
                        if (real - rate as f64).abs() > rate as f64 * 0.01 || std::env::var_os("BJ_VOICE_METER").is_some() {
                            eprintln!("[voice] microphone delivered {real:.0} samples/s, expected {rate} ({:.1}% of the sound lost)", (1.0 - real / rate as f64).max(0.0) * 100.0);
                        }
                        (got, since) = (0, Some(Instant::now()));
                    }
                    if mute.load(Ordering::Relaxed) {
                        return;
                    }
                    let mono: Vec<f32> = data.chunks(ch).map(|f| f.iter().map(|&s| $conv(s)).sum::<f32>() / ch as f32).collect();
                    let out = rs.push(&mono);
                    if !out.is_empty() {
                        let _ = tx.send(out);
                    }
                },
                err.clone(),
                None,
            )?
        }};
    }
    let stream = match sup.sample_format() {
        cpal::SampleFormat::F32 => stream!(f32, |s: f32| s),
        cpal::SampleFormat::I16 => stream!(i16, |s: i16| s as f32 / 32768.0),
        cpal::SampleFormat::I32 => stream!(i32, |s: i32| s as f32 / 2147483648.0),
        cpal::SampleFormat::U16 => stream!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0),
        f => bail!("unsupported microphone sample format {f:?}"),
    };
    stream.play().context("start microphone")?;
    Ok((stream, label))
}

/// Record what the speakers play; None where that is not available (it is only a hint).
fn open_speakers(played: Arc<Mutex<echo::Played>>) -> Option<cpal::Stream> {
    #[cfg(windows)]
    match echo::open_loopback(played) {
        Ok(s) => return Some(s),
        Err(e) => eprintln!("[voice] cannot hear the speakers ({e:#}): sound from them may be taken for speech"),
    }
    #[cfg(not(windows))]
    let _ = played;
    None
}

/// Test speakers (`BJ_PLAY_FILE=clip.wav`): as if the clip played on the speakers, in step with
/// [`file_mic`] (the clip, then 2 s of silence, again and again).
fn file_speakers(path: &Path, played: Arc<Mutex<echo::Played>>) -> Result<()> {
    let clip = read_wav(path)?;
    std::thread::Builder::new().name("bj-file-speakers".into()).spawn(move || {
        let mut next = Instant::now();
        loop {
            for chunk in clip.chunks(FRAME) {
                let dur = Duration::from_micros((chunk.len() as u64 * 1_000_000) / RATE as u64);
                next += dur;
                if let Some(d) = next.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
                let power = chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len().max(1) as f32;
                played.lock().unwrap().push(Instant::now(), dur, power);
            }
            next += Duration::from_secs(2);
        }
    })?;
    Ok(())
}

/// Test input (`BJ_MIC_FILE=clip.wav`): plays the clip in real time, then 2 s of silence, again
/// and again, as if spoken into the microphone. For hands-free soak and latency tests.
fn file_mic(path: &Path, tx: Sender<Vec<f32>>, mute: Arc<AtomicBool>) -> Result<String> {
    let clip = read_wav(path)?;
    let label = format!("file {}", path.display());
    std::thread::Builder::new().name("bj-file-mic".into()).spawn(move || {
        let silence = vec![0.0005f32; RATE * 2];
        let mut next = Instant::now();
        loop {
            for part in [&clip[..], &silence[..]] {
                for chunk in part.chunks(FRAME) {
                    next += Duration::from_micros((chunk.len() as u64 * 1_000_000) / RATE as u64);
                    if let Some(d) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(d);
                    }
                    // Muted: the clip plays on, unheard (as with a real microphone).
                    let frame = if mute.load(Ordering::Relaxed) { vec![0.0005; chunk.len()] } else { chunk.to_vec() };
                    if tx.send(frame).is_err() {
                        return;
                    }
                }
            }
        }
    })?;
    Ok(label)
}

/// Linear resampler to 16 kHz with a simple box pre-filter.
struct Resampler {
    step: f64,
    /// Position of the next output sample, in input samples, relative to `hist[0]`.
    pos: f64,
    /// Input samples not yet fully used (the filter needs `half` samples on each side).
    hist: Vec<f32>,
    half: usize,
    cutoff: f64,
}

/// Sample-rate conversion to 16 kHz with a Blackman-windowed sinc low-pass at 7.4 kHz: speech keeps its
/// consonants and nothing above 8 kHz folds back as hiss (a box average lets much of it through).
impl Resampler {
    fn new(rate: usize) -> Resampler {
        let step = rate as f64 / RATE as f64;
        let half = (8.0 * step.max(1.0)).ceil() as usize;
        Resampler { step, pos: half as f64, hist: vec![0.0; half], half, cutoff: 7400.0 / rate as f64 }
    }
    fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        self.hist.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        let h = self.half as f64;
        let fc = self.cutoff;
        while self.pos + h < self.hist.len() as f64 {
            let c = self.pos.floor() as isize;
            let frac = self.pos - c as f64;
            let mut acc = 0.0f64;
            let mut wsum = 0.0f64;
            for k in -(self.half as isize) + 1..=self.half as isize {
                let x = k as f64 - frac;
                let sinc = if x.abs() < 1e-9 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x) };
                let t = (x + h) / (2.0 * h);
                let win = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * t).cos() + 0.08 * (4.0 * std::f64::consts::PI * t).cos();
                let wgt = sinc * win;
                let idx = c + k;
                if idx >= 0 && (idx as usize) < self.hist.len() {
                    acc += self.hist[idx as usize] as f64 * wgt;
                    wsum += wgt;
                }
            }
            out.push(if wsum.abs() > 1e-9 { (acc / wsum) as f32 } else { 0.0 });
            self.pos += self.step;
        }
        // Keep what the next call still needs.
        let keep_from = (self.pos.floor() as usize).saturating_sub(self.half);
        self.hist.drain(..keep_from);
        self.pos -= keep_from as f64;
        out
    }
}

/// Remove DC and rumble (one-pole high-pass at ~70 Hz) and bring quiet speech up to a steady level
/// (RMS about -22 dBFS, at most 12x gain, peaks kept below full scale).
pub fn condition(audio: &[f32]) -> Vec<f32> {
    let a = (-2.0 * std::f32::consts::PI * 70.0 / RATE as f32).exp();
    let (mut px, mut py) = (0.0f32, 0.0f32);
    let mut out: Vec<f32> = audio
        .iter()
        .map(|&x| {
            let y = a * (py + x - px);
            px = x;
            py = y;
            y
        })
        .collect();
    let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len().max(1) as f32).sqrt();
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if rms > 1e-5 && peak > 1e-5 {
        let gain = (0.08 / rms).min(12.0).min(0.95 / peak).max(1.0);
        out.iter_mut().for_each(|x| *x *= gain);
    }
    out
}

/// True when built with GPU speech recognition: CUDA on Windows, Metal on Apple silicon Macs.
pub const GPU_BUILD: bool = cfg!(feature = "cuda") || cfg!(all(target_os = "macos", target_arch = "aarch64"));

fn model_dirs(repo: &Path) -> Vec<PathBuf> {
    let mut v = vec![repo.join("models")];
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("models"))) {
        v.push(d);
    }
    #[cfg(target_os = "macos")]
    {
        // Inside an app bundle (Contents/MacOS/bungeejump): Contents/Resources/models, then the
        // user's ~/Library/Application Support/bungeejump/models.
        if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().and_then(|p| p.parent()).map(|c| c.join("Resources").join("models"))) {
            v.push(d);
        }
        if let Ok(h) = std::env::var("HOME") {
            v.push(PathBuf::from(h).join("Library").join("Application Support").join("bungeejump").join("models"));
        }
    }
    v
}

/// The Whisper model: `--model`, `BJ_WHISPER_MODEL`, else the best one in `models/`:
/// large-v3-turbo when the GPU build is in use, else small.en / base.en.
pub fn find_model(explicit: Option<&str>, repo: &Path) -> Result<PathBuf> {
    let names: &[&str] = if GPU_BUILD {
        &["ggml-large-v3-turbo-q8_0.bin", "ggml-large-v3-turbo.bin", "ggml-large-v3-turbo-q5_0.bin", "ggml-small.en.bin", "ggml-base.en.bin"]
    } else {
        &["ggml-small.en.bin", "ggml-base.en.bin", "ggml-large-v3-turbo-q5_0.bin"]
    };
    let mut cands: Vec<PathBuf> = explicit.map(PathBuf::from).into_iter().chain(std::env::var("BJ_WHISPER_MODEL").ok().map(PathBuf::from)).collect();
    for d in model_dirs(repo) {
        cands.extend(names.iter().map(|n| d.join(n)));
    }
    cands.iter().find(|p| p.is_file()).cloned()
        .ok_or_else(|| anyhow!("no Whisper model found (looked in {}); download ggml-base.en.bin into models/", repo.join("models").display()))
}

/// Silero VAD model (`models/ggml-silero-*.bin`), if present.
pub fn find_vad(repo: &Path) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BJ_VAD_MODEL") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    for d in model_dirs(repo) {
        if let Ok(rd) = std::fs::read_dir(&d) {
            let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("ggml-silero") && n.ends_with(".bin"))).collect();
            v.sort();
            if let Some(p) = v.pop() {
                return Some(p);
            }
        }
    }
    None
}

/// How sure we are that the words are what was said.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// Whisper was confident.
    Sure,
    /// Low confidence, but a second, more careful decode agreed.
    Confirmed,
    /// The two decodes disagree, or both are unsure: ask the user before acting. `alt` is the
    /// other reading, if any.
    Unsure { alt: Option<String> },
}

#[derive(Debug, Clone)]
pub struct Transcript {
    pub text: String,
    pub heard: Heard,
    pub conf: f32,
    pub check: Check,
    /// Speaker stopped -> transcript ready.
    pub latency: Duration,
    pub whisper: Duration,
    pub audio_ms: u32,
    /// Words the recognizer was unsure of (see [`Recog::unsure`]).
    pub unsure: Vec<String>,
    /// The speakers were playing while it was said (a video, music): it may be their sound.
    pub speakers: echo::Speakers,
    /// How loud the speech was at the microphone (dB full scale; see [`Utterance::level_db`]).
    pub level_db: f32,
}

#[derive(Clone)]
pub struct ListenOptions {
    pub model: PathBuf,
    pub vad_model: Option<PathBuf>,
    pub mic: Option<String>,
    pub gpu: bool,
    pub vad: VadConfig,
    pub mode: WakeMode,
    /// Extra words to help spelling (app names...), appended to the default hint.
    pub vocabulary: String,
    /// Below this mean token probability a sentence is double-checked.
    pub verify_below: f32,
    /// Interim decodes while you speak (live captions); GPU only by default.
    pub live_captions: bool,
    /// Spoken language: "en", "auto" (any language Whisper knows), or a code such as "hi", "kn".
    pub language: String,
}

impl ListenOptions {
    pub fn new(model: PathBuf) -> ListenOptions {
        ListenOptions { model, vad_model: None, mic: None, gpu: GPU_BUILD && std::env::var_os("BJ_VOICE_CPU").is_none(), vad: VadConfig::default(), mode: WakeMode::WakeWord, vocabulary: String::new(), verify_below: 0.80, live_captions: GPU_BUILD, language: "en".into() }
    }
}

/// Transcribe, and double-check unsure sentences with a second, careful decode.
pub fn recognize(tr: &mut Transcriber, audio: &[f32], verify_below: f32) -> Result<Option<(Recog, Check)>> {
    let conditioned = condition(audio);
    let audio = &conditioned[..];
    // On the GPU, beam search costs ~0.1 s and reads names and accents better: use it first, and
    // greedy decoding as the cross-check.
    let first_beam = tr.gpu;
    let r = tr.transcribe(audio, first_beam)?;
    if is_noise(&r.text) || r.no_speech > 0.85 && r.conf < 0.6 || noise_fragment(&r.text, r.conf) {
        return Ok(None);
    }
    let words = norm(&r.text).split(' ').count();
    if (r.conf >= verify_below && r.min_p >= 0.25) || words > 24 {
        return Ok(Some((r, Check::Sure)));
    }
    let b = tr.transcribe(audio, !first_beam)?;
    if canonical(&b.text) == canonical(&r.text) {
        if made_up_reading(&r.text, &tr.prompt, r.min_p.max(b.min_p)) {
            return Ok(None);
        }
        let conf = r.conf.max(b.conf);
        return Ok(Some((Recog { conf, ..r }, Check::Confirmed)));
    }
    // Disagreement: keep the reading the model is surer of; the user confirms it.
    let (best, other) = if b.conf > r.conf { (b, r) } else { (r, b) };
    if is_noise(&best.text) || noise_fragment(&best.text, best.conf.max(other.conf)) || made_up_reading(&best.text, &tr.prompt, best.min_p) {
        return Ok(None);
    }
    let mut best = best;
    for w in differing_words(&best.text, &other.text) {
        if !best.unsure.contains(&w) && best.unsure.len() < 4 {
            best.unsure.push(w);
        }
    }
    let alt = (!is_noise(&other.text)).then_some(other.text);
    if best.conf >= 0.9 && best.min_p >= 0.4 {
        return Ok(Some((best, Check::Sure)));
    }
    Ok(Some((best, Check::Unsure { alt })))
}

/// Runs microphone + segmenter + Whisper on background threads and delivers transcripts.
pub struct Listener {
    pub rx: Receiver<Transcript>,
    /// The microphone was unplugged or disabled: drop this listener and start a new one.
    pub lost: Arc<AtomicBool>,
    /// The voice process (see [`worker`]) stopped on its own: start a new listener.
    pub crashed: Arc<AtomicBool>,
    pub mute: Arc<AtomicBool>,
    pub mic: String,
    /// Live microphone level in dBFS (f32 bits), for a meter.
    pub level: Arc<AtomicU32>,
    /// True while the speech detector is inside an utterance.
    pub speech: Arc<AtomicBool>,
    /// True after 5 s of pure digital silence: the mic is muted or held by another app.
    pub dead: Arc<AtomicBool>,
    /// True when Silero (neural) speech detection is in use.
    pub neural: bool,
    pub model: String,
    pub gpu: bool,
    /// True while Whisper is working on an utterance.
    pub thinking: Arc<AtomicBool>,
    /// Live caption of the sentence being spoken (a quick interim decode); empty between sentences.
    pub partial: Arc<std::sync::Mutex<String>>,
    /// Push-to-talk: set while the talk key is held; clearing it ends the sentence at once.
    pub hold: Arc<AtomicBool>,
    /// What is on the screen and what was said before (see [`with_context`]): read by Whisper
    /// with its spelling hints, so words that fit the moment come out right.
    pub context: Arc<std::sync::Mutex<String>>,
    _stream: Option<cpal::Stream>,
    /// Records what the speakers play (see [`echo`]).
    _play: Option<cpal::Stream>,
    _worker: Option<worker::Worker>,
}

enum Job {
    Final(Utterance),
    /// Interim audio of the sentence in progress, with its sentence number.
    Partial(Vec<f32>, u64),
}

impl Listener {
    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// `mute` drops microphone input while set (share it with the speaker so we do not hear ourselves).
    pub fn start(opts: ListenOptions, mute: Arc<AtomicBool>) -> Result<Listener> {
        let mut tr = Transcriber::load(&opts.model, opts.gpu)?;
        tr.set_language(&opts.language);
        if !opts.vocabulary.trim().is_empty() {
            tr.prompt = format!("{} {}", DEFAULT_PROMPT, opts.vocabulary.trim());
        }
        // Warm up: the first decode allocates buffers (and loads GPU kernels).
        let _ = tr.transcribe(&vec![0.0; RATE], false);
        let base_prompt = tr.prompt.clone();
        let context: Arc<std::sync::Mutex<String>> = Default::default();
        let vad = match &opts.vad_model {
            Some(p) => match Vad::load(p) {
                Ok(v) => Some(v),
                Err(e) => {
                    eprintln!("[voice] {e:#}; using the loudness detector");
                    None
                }
            },
            None => None,
        };
        let neural = vad.is_some();
        let (atx, arx) = std::sync::mpsc::channel::<Vec<f32>>();
        let lost = Arc::new(AtomicBool::new(false));
        let (stream, label) = match std::env::var("BJ_MIC_FILE") {
            Ok(f) => (None, file_mic(Path::new(&f), atx, mute.clone())?),
            Err(_) => {
                let (s, l) = open_mic(opts.mic.as_deref(), atx, mute.clone(), lost.clone())?;
                (Some(s), l)
            }
        };
        // What the speakers play, to tell their sound from the user's voice.
        let played: Arc<Mutex<echo::Played>> = Default::default();
        let play = match std::env::var("BJ_PLAY_FILE") {
            Ok(f) => {
                file_speakers(Path::new(&f), played.clone())?;
                None
            }
            Err(_) if std::env::var_os("BJ_VOICE_NO_ECHO").is_some() || std::env::var_os("BJ_MIC_FILE").is_some() => None,
            Err(_) => open_speakers(played.clone()),
        };
        let (ttx, trx) = std::sync::mpsc::channel::<Transcript>();
        let (utx, urx) = std::sync::mpsc::channel::<Job>();
        let partial = Arc::new(std::sync::Mutex::new(String::new()));
        let live = opts.live_captions;
        let meter = std::env::var("BJ_VOICE_METER").is_ok();
        let level = Arc::new(AtomicU32::new((-90.0f32).to_bits()));
        let speech = Arc::new(AtomicBool::new(false));
        let dead = Arc::new(AtomicBool::new(false));
        let thinking = Arc::new(AtomicBool::new(false));
        let (lv, sp, dd) = (level.clone(), speech.clone(), dead.clone());
        let vcfg = opts.vad.clone();
        let hold = Arc::new(AtomicBool::new(false));
        let hd = hold.clone();
        let pl = played.clone();
        std::thread::spawn(move || {
            let mut seg = Segmenter::new(vcfg, vad);
            // The speakers' sound alone is dropped; otherwise the transcript says they played.
            let judge = |mut u: Utterance| -> Option<Utterance> {
                u.speakers = echo::judge_audio(&pl.lock().unwrap(), &u.audio, u.started());
                if u.speakers == echo::Speakers::Only {
                    eprintln!("[voice] sound from the speakers, not a voice: ignored");
                    return None;
                }
                Some(u)
            };
            let mut n = 0u64;
            let mut zero_since: Option<Instant> = None;
            let (mut sentence, mut sent_len, mut was_speech) = (0u64, 0usize, false);
            for chunk in arx {
                let h = hd.load(Ordering::Relaxed);
                let let_go = seg.hold && !h;
                seg.hold = h;
                for u in seg.push(&chunk) {
                    if let Some(u) = judge(u) {
                        let _ = utx.send(Job::Final(u));
                    }
                }
                if let_go {
                    if let Some(u) = seg.cut() {
                        let _ = utx.send(Job::Final(u));
                    }
                }
                // Live captions: every ~0.6 s of new speech, a quick decode of the sentence so far.
                let in_speech = seg.in_speech();
                if in_speech && !was_speech {
                    sentence += 1;
                    sent_len = 0;
                }
                was_speech = in_speech;
                if live {
                    if let Some(a) = seg.partial() {
                        if a.len() >= RATE * 7 / 10 && a.len() >= sent_len + RATE * 6 / 10 {
                            sent_len = a.len();
                            let from = Instant::now().checked_sub(Duration::from_millis((a.len() * 1000 / RATE) as u64)).unwrap_or_else(Instant::now);
                            if echo::judge_audio(&pl.lock().unwrap(), a, from) == echo::Speakers::Only {
                                continue; // no captions for a video's sound
                            }
                            let _ = utx.send(Job::Partial(a.to_vec(), sentence));
                        }
                    }
                }
                lv.store(seg.level_db.to_bits(), Ordering::Relaxed);
                sp.store(seg.in_speech(), Ordering::Relaxed);
                let peak = chunk.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                if peak < 1e-6 {
                    let since = *zero_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(5) && !dd.swap(true, Ordering::Relaxed) {
                        eprintln!("[voice] the microphone gives pure silence: it may be muted, or another app (Moises Live, DaVinci Resolve, ...) holds it. Try --mic.");
                    }
                } else {
                    zero_since = None;
                    dd.store(false, Ordering::Relaxed);
                }
                n += 1;
                if meter && n % 25 == 0 {
                    eprintln!("[voice] level {:.0} dB, speech p {:.2}{}", seg.level_db, seg.prob, if seg.in_speech() { " SPEECH" } else { "" });
                }
            }
        });
        let (model_name, gpu) = (opts.model.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string(), tr.gpu);
        let (mode, verify_below, th, pt) = (opts.mode, opts.verify_below, thinking.clone(), partial.clone());
        let ctx = context.clone();
        std::thread::spawn(move || {
            let mut backlog: std::collections::VecDeque<Job> = Default::default();
            let mut finished = 0u64;
            loop {
                let job = match backlog.pop_front() {
                    Some(j) => j,
                    None => match urx.recv() {
                        Ok(j) => j,
                        Err(_) => break,
                    },
                };
                // Take everything queued: finals first, and only the newest interim.
                backlog.extend(urx.try_iter());
                backlog.push_front(job);
                let job = match backlog.iter().position(|j| matches!(j, Job::Final(_))) {
                    Some(i) => backlog.remove(i).unwrap(),
                    None => {
                        let last = backlog.pop_back().unwrap();
                        backlog.clear();
                        last
                    }
                };
                // The screen and what was said before, as they are now.
                tr.prompt = with_context(&base_prompt, &ctx.lock().unwrap());
                let u = match job {
                    Job::Partial(audio, id) => {
                        if id <= finished {
                            continue;
                        }
                        if let Ok(r) = tr.transcribe(&condition(&audio), false) {
                            if !is_noise(&r.text) {
                                *pt.lock().unwrap() = collapse_repeats(r.text.trim());
                            }
                        }
                        continue;
                    }
                    Job::Final(u) => u,
                };
                finished += 1;
                let t0 = Instant::now();
                th.store(true, Ordering::Relaxed);
                let res = recognize(&mut tr, &u.audio, verify_below);
                th.store(false, Ordering::Relaxed);
                pt.lock().unwrap().clear();
                let (r, check) = match res {
                    Ok(Some(x)) => x,
                    Ok(None) => continue,
                    Err(e) => {
                        eprintln!("[voice] {e:#}");
                        continue;
                    }
                };
                let heard = classify(&r.text, mode);
                let _ = ttx.send(Transcript {
                    text: r.text,
                    heard,
                    conf: r.conf,
                    check,
                    latency: u.ended.elapsed(),
                    whisper: t0.elapsed(),
                    audio_ms: (u.audio.len() * 1000 / RATE) as u32,
                    unsure: r.unsure,
                    speakers: u.speakers,
                    level_db: u.level_db,
                });
            }
        });
        Ok(Listener { rx: trx, lost, crashed: Arc::new(AtomicBool::new(false)), mute, mic: label, level, speech, dead, neural, model: model_name, gpu, thinking, partial, hold, context, _stream: stream, _play: play, _worker: None })
    }
}

/// Whisper on a WAV file (16-bit PCM or float, any rate/channels), for tests and `bj listen --file`.
pub fn read_wav(path: &Path) -> Result<Vec<f32>> {
    let b = std::fs::read(path)?;
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        bail!("not a WAV file");
    }
    let (mut ch, mut rate, mut bits, mut fmt) = (1usize, 16000usize, 16u16, 1u16);
    let mut i = 12;
    let mut data: &[u8] = &[];
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            ch = u16::from_le_bytes([body[2], body[3]]) as usize;
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            data = body;
        }
        i += 8 + len + (len & 1);
    }
    let samples: Vec<f32> = match (fmt, bits) {
        (1, 16) => data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
        (3, 32) | (0xFFFE, 32) => data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect(),
        _ => bail!("unsupported WAV format {fmt}/{bits}-bit"),
    };
    let mono: Vec<f32> = samples.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
    Ok(Resampler::new(rate).push(&mono))
}

#[cfg(test)]
mod tests {
    #[test]
    fn noise_copying_the_hints_is_left_out() {
        let p = DEFAULT_PROMPT;
        assert!(made_up_reading("Set volume to 30.", p, 0.02));
        assert!(made_up_reading("Open Swigy.", p, 0.07));
        assert!(made_up_reading("Click. Click.", p, 0.03));
        assert!(made_up_reading("Set volume. Set volume.", p, 0.01));
        assert!(made_up_reading("Set volume to 30. Open Swiggy, Zomato, Notion, Spotify, e-mail.", p, 0.02));
        assert!(!made_up_reading("Set volume to 30.", p, 0.4), "a clear reading stays");
        assert!(!made_up_reading("Open the first profile.", p, 0.05), "not all hint words");
        assert!(edit1("swigy", "swiggy") && edit1("cat", "cut") && !edit1("cat", "dog") && edit1("a", "a"));
    }

    #[test]
    fn made_up_sentences_are_left_out() {
        assert_eq!(drop_made_up("Zoom. See you next time."), "Zoom.");
        assert_eq!(drop_made_up("and search bar. Thank you."), "and search bar.");
        assert_eq!(drop_made_up("Hi, everyone. Thank you. Thank you."), "Hi, everyone.");
        assert_eq!(drop_made_up("So, thank you so much. Thank you so much."), "");
        assert_eq!(drop_made_up("For more information. Thank you."), "");
        assert_eq!(drop_made_up("And I'll see you in the next one."), "");
        assert_eq!(drop_made_up("Like this video."), "Like this video.");
        assert_eq!(drop_made_up("Open the link in the email."), "Open the link in the email.");
        assert_eq!(drop_made_up("Subscribe to this channel."), "Subscribe to this channel.");
        assert_eq!(drop_made_up("Open Chrome"), "Open Chrome");
        assert_eq!(drop_made_up("Set volume to 2.5 please."), "Set volume to 2.5 please.");
        assert!(noise_fragment("and edit it out.", 0.32) && noise_fragment("on top of the page.", 0.39));
        assert!(!noise_fragment("Open Chrome.", 0.3) && !noise_fragment("iPhone settings", 0.3) && !noise_fragment("open chrome", 0.8));
    }

    #[test]
    fn numbers_do_not_leak_into_hearing() {
        assert_eq!(drop_number_runs("Open Chrome-0.1.0-1.0.0.1.0.1.0.0.1.0.1"), "Open Chrome");
        assert_eq!(drop_number_runs("open upfavor 0.1.1.1.1.1.1.1"), "open upfavor");
        assert_eq!(drop_number_runs("Set volume to 30."), "Set volume to 30.");
        assert_eq!(drop_number_runs("Zoom to 1.5 times"), "Zoom to 1.5 times");
        assert_eq!(context_item("bungeejump-0.1.0-win64"), None);
        assert_eq!(context_item("SHA256SUMS.txt"), None);
        assert_eq!(context_item("README.md").as_deref(), Some("README"));
        assert_eq!(context_item("Inbox (3)").as_deref(), Some("Inbox"));
        assert_eq!(context_item("Row Charlie").as_deref(), Some("Row Charlie"));
        assert!(!with_context("Base.", "Window: app 0.1.0.").contains("0.1"));
    }

    #[test]
    fn screen_context_goes_last_and_is_cut() {
        assert_eq!(with_context("Open Chrome.", "  "), "Open Chrome.");
        let p = with_context("Open Chrome.", "Window: Gmail. On screen: Inbox, Drafts.");
        assert_eq!(p, "Open Chrome. Window: Gmail. On screen: Inbox, Drafts.");
        let long = format!("On screen: {}", vec!["Button"; 200].join(", "));
        let p = with_context("Base.", &long);
        assert!(p.len() <= "Base. ".len() + MAX_CONTEXT);
        assert!(!p.ends_with(','), "cut at a word: {p}");
    }

    use super::*;
    #[test]
    fn unsure_words_from_token_probabilities() {
        // " Open" " Fast" " Pro" "file" ".": "fast" is the weak word; "profile" is two pieces.
        let text = " Open Fast Profile.";
        let toks = [(0, 0.97), (5, 0.31), (10, 0.9), (14, 0.45), (18, 0.99)];
        assert_eq!(unsure_words(text, &toks, 0), vec!["fast".to_string(), "profile".to_string()]);
        // The wake word is left out.
        let text = " Bungee, open fast profile";
        let toks = [(0, 0.1), (8, 0.9), (13, 0.3), (18, 0.9)];
        assert_eq!(unsure_words(text, &toks, wake_span(text)), vec!["fast".to_string()]);
        assert!(unsure_words(" Open Spotify", &[(0, 0.9), (5, 0.95)], 0).is_empty());
        assert_eq!(differing_words("Open fast profile.", "Open first profile"), vec!["fast".to_string()]);
        assert!(differing_words("Bungee, open Figma", "Bungie open figma").is_empty());
    }
    #[test]
    fn far_voices() {
        let mut u = UserLevel::default();
        assert!(!u.far(-60.0), "nothing learned yet");
        for db in [-18.0, -20.0, -17.0] {
            u.heard(db);
        }
        assert!(!u.far(-24.0));
        assert!(!u.far(-31.0));
        assert!(u.far(-36.0));
        u.heard(-120.0); // not a level
        assert!(u.far(-36.0));
    }

    #[test]
    fn wake_word() {
        assert_eq!(parse_wake("Bungee, open Spotify."), Heard::Command("open spotify".into()));
        assert_eq!(parse_wake("Hey Bungie, set volume to 30%."), Heard::Command("set volume to 30%".into()));
        assert_eq!(parse_wake("Bungee jump, switch to Chrome"), Heard::Command("switch to chrome".into()));
        assert_eq!(parse_wake("Bungee."), Heard::WakeOnly);
        assert_eq!(parse_wake("OK bungee please mute"), Heard::Command("mute".into()));
        assert!(matches!(parse_wake("I went bungee jumping last week"), Heard::Other(_)));
        assert!(matches!(parse_wake("Open Spotify"), Heard::Other(_)));
        assert!(is_noise("[BLANK_AUDIO]") && is_noise(" Thank you.") && is_noise("(music)"));
    }

    #[test]
    fn hinglish_and_drafts() {
        assert_eq!(looks_like_command("Draft an email to Ravi about the meeting."), Some("draft an email to ravi about the meeting".into()));
        assert_eq!(looks_like_command("Compose a mail to my manager"), Some("compose a mail to my manager".into()));
        assert_eq!(looks_like_command("Gmail kholo."), Some("open gmail".into()));
        assert_eq!(looks_like_command("Gmail. Colo."), Some("open gmail".into()));
        assert_eq!(looks_like_command("Chrome band karo"), Some("close chrome".into()));
        assert_eq!(looks_like_command("Arijit Singh ke gaane bajao"), Some("play arijit singh ke gaane".into()));
        assert_eq!(looks_like_command("volume badhao"), Some("volume up".into()));
        assert_eq!(looks_like_command("I was telling him about it yesterday"), None);
    }

    #[test]
    fn resampler_and_conditioning() {
        // 48 kHz: a 1 kHz tone survives, a 12 kHz tone (would alias to 4 kHz) is removed.
        let tone = |f: f32, n: usize| (0..n).map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / 48000.0).sin() * 0.5).collect::<Vec<f32>>();
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let mut r = Resampler::new(48000);
        let mut low = vec![];
        for c in tone(1000.0, 48000).chunks(480) {
            low.extend(r.push(c));
        }
        assert!((low.len() as i32 - 16000).abs() < 40, "{}", low.len());
        assert!(rms(&low[200..]) > 0.3, "1 kHz passes");
        let mut r = Resampler::new(48000);
        let mut high = vec![];
        for c in tone(12000.0, 48000).chunks(480) {
            high.extend(r.push(c));
        }
        assert!(rms(&high[200..]) < 0.02, "12 kHz is filtered: {}", rms(&high[200..]));
        let quiet: Vec<f32> = tone(300.0, 16000).iter().map(|x| x * 0.02).collect();
        let c = condition(&quiet);
        assert!(rms(&c) > 4.0 * rms(&quiet));
    }

    #[test]
    fn always_on_commands() {
        let c = |s: &str| classify(s, WakeMode::Always);
        assert_eq!(c("Open Spotify."), Heard::Command("open spotify".into()));
        assert_eq!(c("Could you please open amazon.com?"), Heard::Command("open amazon.com".into()));
        assert_eq!(c("Okay, now play Arijit Singh on YouTube."), Heard::Command("play arijit singh on youtube".into()));
        assert_eq!(c("I want to set volume to 30%"), Heard::Command("set volume to 30%".into()));
        assert_eq!(c("In Calculator, compute 125 times 8."), Heard::Command("in calculator compute 125 times 8".into()));
        assert!(matches!(c("I went to the market yesterday and it was crowded."), Heard::Other(_)));
        assert!(matches!(c("What time is the meeting?"), Heard::Other(_)));
        assert_eq!(c("How many views does this video have?"), Heard::Command("how many views does this video have".into()));
        assert_eq!(c("What's the weather right now here?"), Heard::Command("what's the weather right now here".into()));
        assert!(matches!(c("In my opinion that movie was great."), Heard::Other(_)));
        assert!(matches!(c("Open Spotify"), Heard::Command(_)));
        assert!(matches!(classify("Open Spotify", WakeMode::WakeWord), Heard::Other(_)));
        assert_eq!(norm("Meeting at 10:30, okay."), "meeting at 10:30 okay");
        assert_eq!(parse_wake("Bungee. Bungee."), Heard::WakeOnly);
        assert_eq!(wake_span(" Hey Bungie, switch"), " Hey Bungie".len());
        assert_eq!(wake_span(" Bungee. Set volume"), " Bungee".len());
        assert_eq!(wake_span(" Open Bungee"), 0);
        assert_eq!(collapse_repeats("Stop. Stop. Stop. Stop. Stop."), "Stop. Stop.");
        assert_eq!(collapse_repeats("open the door open the door open the door now"), "open the door open the door now");
        assert_eq!(canonical("Hey Bungie, switch to Paint."), canonical("Hey Bungee, Switch to Paint"));
    }

    /// Sentences from real use: commands that were dropped as chatter, chatter that ran as a
    /// command, and words speech-to-text got wrong.
    #[test]
    fn heard_in_real_use() {
        let c = |s: &str| classify(s, WakeMode::Always);
        let cmd = |s: &str| match c(s) {
            Heard::Command(x) => x,
            h => panic!("{s:?} should be a command, got {h:?}"),
        };
        let other = |s: &str| assert!(matches!(c(s), Heard::Other(_)), "{s:?} should be ignored, got {:?}", c(s));
        // Dropped before, commands now.
        assert_eq!(cmd("Subject to be Hello."), "set the subject to hello");
        assert_eq!(cmd("Subject has hello."), "set the subject to hello");
        assert_eq!(cmd("Body could be welcome to the team."), "set the body to welcome to the team");
        assert_eq!(cmd("The subject of the email should be Q3 numbers."), "set the subject to q3 numbers");
        assert_eq!(cmd("Elaborate the body."), "elaborate the body");
        assert_eq!(cmd("Expand the body to more professional."), "expand the body to more professional");
        assert_eq!(cmd("Enlarge the canvas."), "enlarge the canvas");
        assert_eq!(cmd("Expand the canvas."), "expand the canvas");
        assert_eq!(cmd("Enter."), "enter");
        assert_eq!(cmd("Stop."), "stop");
        assert_eq!(cmd("Close it."), "close it");
        assert_eq!(cmd("Undo."), "undo");
        assert_eq!(cmd("Right click on the file."), "right click on the file");
        assert_eq!(cmd("Like this video."), "like this video");
        assert_eq!(cmd("Open it."), "open it");
        // Chatter that ran as a command before, ignored now.
        other("Let's go.");
        other("Right?");
        other("Open, yes.");
        other("Like a dick sister.");
        other("Go.");
        other("Up.");
        other("Okay.");
        other("Startup.");
        other("I went to the market and it was crowded.");
        other("Thank you, gentlemen.");
        // Misheard words, fixed.
        assert_eq!(fix_heard("make this video full script", ""), "make this video full screen");
        assert_eq!(fix_heard("open crow", ""), "open chrome");
        assert_eq!(fix_heard("book mover tickets", ""), "book movie tickets");
        assert_eq!(fix_heard("open charge gpt", ""), "open chatgpt");
        assert_eq!(fix_heard("open charged gpt again", ""), "open chatgpt again");
        assert_eq!(fix_heard("align the status quo to the top", "Figma"), "align the status bar to the top");
        assert_eq!(fix_heard("put the shades bar in frame 4", ""), "put the status bar in frame 4");
        assert_eq!(fix_heard("remove other things apart from circle and shed spar", ""), "remove other things apart from circle and status bar");
        assert_eq!(fix_heard("i'll end it to the top", ""), "align it to the top");
        assert_eq!(fix_heard("open new chart", "ChatGPT"), "open new chat");
        assert_eq!(fix_heard("open new chart", "Excel"), "open new chart");
        assert_eq!(fix_heard("draw a chart", "ChatGPT"), "draw a chart");
        assert_eq!(fix_heard("open spotify", "ChatGPT"), "open spotify");
    }

    #[test]
    fn holding_the_key_keeps_the_sentence_and_letting_go_ends_it() {
        let mut s = Segmenter::new(VadConfig { silence_ms: 400, margin_db: 10.0, max_ms: 12000, min_ms: 250, threshold: 0.5, denoise: false, ..VadConfig::default() }, None);
        let quiet: Vec<f32> = (0..RATE).map(|i| ((i * 7919) % 100) as f32 / 100000.0).collect();
        let tone: Vec<f32> = (0..RATE).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        s.hold = true;
        assert!(s.push(&quiet).is_empty());
        assert!(s.push(&tone).is_empty());
        assert!(s.push(&quiet).is_empty(), "a pause while the key is held does not end the sentence");
        assert!(s.push(&tone[..RATE / 2]).is_empty());
        s.hold = false;
        let u = s.cut().expect("letting go ends the sentence");
        assert!(u.audio.len() > RATE * 2, "both parts are in one sentence: {}", u.audio.len());
        assert!(s.cut().is_none());
    }

    #[test]
    fn segmenter_cuts_speech() {
        let mut s = Segmenter::new(VadConfig { silence_ms: 400, margin_db: 10.0, max_ms: 12000, min_ms: 250, threshold: 0.5, denoise: false, ..VadConfig::default() }, None);
        let quiet: Vec<f32> = (0..RATE).map(|i| ((i * 7919) % 100) as f32 / 100000.0).collect();
        let tone: Vec<f32> = (0..RATE).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        assert!(s.push(&quiet).is_empty());
        assert!(s.push(&tone).is_empty());
        let out = s.push(&quiet);
        assert_eq!(out.len(), 1);
        let ms = out[0].audio.len() * 1000 / RATE;
        assert!((1000..1800).contains(&ms), "utterance {ms} ms");
    }
}
