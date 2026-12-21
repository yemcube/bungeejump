//! Reflex intents (route R1): simple commands handled by rules, with no model call.
//! The parser only accepts a whole intent that matches a pattern; anything else (two actions,
//! extra words) goes to the planner. Every reflex action still goes through the kill switch.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub enum Reflex {
    /// Launch the app (a new window or tab).
    Open(String),
    /// Bring an existing window of the app to the front; launch it if none.
    SwitchTo(String),
    /// Open a Settings page by its ms-settings URI.
    Settings { page: String, uri: String },
    VolumeStep { up: bool, points: u32 },
    VolumeSet(u32),
    Mute(bool),
    Media(&'static str),
    Window(&'static str),
    /// Open a web page (a known site, a domain or a search), optionally in a named browser.
    OpenUrl { url: String, browser: Option<String> },
    /// Close the front window ("close it"), or the app's front window ("close Chrome");
    /// `all`: every window of the app ("quit Chrome").
    Close { app: Option<String>, all: bool },
    /// Close the current tab (ctrl+w in the front window).
    CloseTab,
    /// Close every app window ("close everything"), or all but the one in front ("close the
    /// other windows"). Asks first.
    CloseAll { keep_top: bool },
    /// A new tab in the front browser window (or the first browser window): ctrl+t.
    NewTab,
    /// Switch to an open browser tab by its title ("go to the Zoho tab", "go to Zoho Mail in Chrome").
    /// No match: the site in that browser, else the planner.
    Tab { what: String, browser: Option<String> },
    /// A key chord in the front window, `times` times: back, forward, reload, scroll, zoom, tab N,
    /// copy/paste ("go back twice", "refresh", "scroll down", "zoom in", "go to the second tab").
    Nav { key: &'static str, times: u32 },
    /// "search for X" with no site named: the search of the site the front tab is on, else Google.
    SearchHere(String),
    /// Move the front window (or the app's) to a part of the screen (see `Platform::place_window`).
    Place { app: Option<String>, place: &'static str },
    /// Keep a fact about the user ("remember my brand is Acme").
    Remember(String),
    /// Forget facts that match ("forget my brand").
    Forget(String),
    /// "What do you know about me?"
    Recall,
    /// Undo, reopen, redo or repeat an earlier request (see `crate::undo`).
    History(Hist),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Hist {
    /// "undo", "undo the last two things": put back what the last N requests did.
    Undo(u32),
    /// "open it again", "bring it back", "reopen the window": the last thing closed or hidden.
    Reopen,
    /// "redo": run the last undone request again.
    Redo,
    /// "do it again", "repeat that": run the last request again.
    Again,
}

/// Undo / reopen / redo / again phrases.
fn history(s: &str) -> Option<Reflex> {
    let s = s.trim_start_matches("can you ").trim_start_matches("could you ").trim_start_matches("now ").trim();
    let n = |w: &str| -> Option<u32> {
        Some(match w {
            "two" | "2" | "twice" => 2,
            "three" | "3" => 3,
            "four" | "4" => 4,
            "five" | "5" => 5,
            _ => return None,
        })
    };
    const THING: &str = r"(?:things?|tasks?|steps?|actions?|changes?|ones?|requests?|commands?)";
    let undo = re(&format!(
        r"^(?:undo|revert|reverse|take back|put back)(?:\s+(?:it|this|that|everything|all that|that change|what you (?:just )?did|the last {THING}|(?:the\s+)?last (\w+) {THING}|(twice|two times|three times|(\w+) times)))?(?:\s+(?:please|again))?$"
    ));
    if let Some(c) = undo.captures(s) {
        let times = [c.get(1), c.get(2), c.get(3)].into_iter().flatten().find_map(|m| n(m.as_str().trim_end_matches(" times"))).unwrap_or(1);
        return Some(Reflex::History(Hist::Undo(times)));
    }
    if re(r"^restore\s+(?:the (?:one|window|app) i (?:just )?closed|what (?:i|you) (?:just )?closed)$|^(?:re-?open|bring back|get back)(?:\s+(?:it|that|this|them|the (?:window|app|application|program)|the last (?:one|window|app)|the (?:one|window|app) i (?:just )?closed|what (?:i|you) (?:just )?closed))?(?:\s+again)?$|^(?:open|bring|get|show)\s+(?:it|that|this|them|the (?:window|app|application|last one))\s+(?:again|back)(?:\s+again)?$|^(?:re-?open|open)\s+(?:it|that|the window)\s+again$").is_match(s) {
        return Some(Reflex::History(Hist::Reopen));
    }
    if re(r"^redo(?:\s+(?:it|this|that|the last (?:one|thing|step)))?$").is_match(s) {
        return Some(Reflex::History(Hist::Redo));
    }
    if re(&format!(r"^(?:(?:do|try)\s+(?:it|that|this|the same(?:\s+thing)?)\s+again|again|once more|one more time|same again|repeat(?:\s+(?:it|that|this|the last {THING}))?|do the same(?:\s+thing)?(?:\s+again)?)$")).is_match(s) {
        return Some(Reflex::History(Hist::Again));
    }
    None
}

/// The part of the screen a phrase names ("the top left corner", "left half", "a quarter of the screen").
pub fn place_of(phrase: &str) -> Option<&'static str> {
    let p = phrase.to_lowercase().replace('-', " ");
    let p = p.trim().trim_start_matches("the ").trim_start_matches("a ").trim();
    const VOCAB: &[&str] = &["left", "right", "top", "bottom", "upper", "lower", "half", "quarter", "corner", "third", "center", "centre",
        "middle", "side", "part", "portion", "screen", "monitor", "display", "other", "next", "second", "full", "whole", "entire", "of",
        "the", "my", "a", "one", "fullscreen", "maximum", "hand", "this", "that"];
    if p.split_whitespace().any(|w| !VOCAB.contains(&w)) {
        return None;
    }
    let has = |w: &str| p.split_whitespace().any(|x| x == w);
    let any = |ws: &[&str]| ws.iter().any(|w| p.contains(w));
    if any(&["other monitor", "next monitor", "other screen", "second screen", "next screen", "other display", "second monitor", "next display"]) {
        return Some("next-monitor");
    }
    if any(&["full screen", "fullscreen", "whole screen", "entire screen", "maximum"]) || p == "full" {
        return Some("maximize");
    }
    let left = has("left");
    let right = has("right");
    let top = has("top") || has("upper");
    let bottom = has("bottom") || has("lower");
    if has("third") {
        return Some(if left { "left-third" } else if right { "right-third" } else { "center-third" });
    }
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => "top-left",
        (true, _, _, true) => "top-right",
        (_, true, true, _) => "bottom-left",
        (_, true, _, true) => "bottom-right",
        (_, _, true, _) => "left",
        (_, _, _, true) => "right",
        (true, ..) => "top",
        (_, true, ..) => "bottom",
        _ if has("quarter") || has("corner") => "quarter",
        _ if has("center") || has("centre") || has("middle") => "center",
        _ if has("half") => "left",
        _ => return None,
    })
}

fn window_words(app: &str) -> Option<String> {
    let a = app.trim().trim_start_matches("the ").trim_end_matches(" window").trim_end_matches(" app").trim();
    match a {
        "" | "it" | "this" | "that" | "window" | "this window" | "that window" | "current window" | "the window" | "current" => None,
        a => Some(a.to_string()),
    }
}

/// Window, tab and memory commands: "close it", "close chrome", "move this to the left half",
/// "put chrome in the top right corner", "remember my brand is Acme".
fn windows_and_memory(s: &str) -> Option<Reflex> {
    static W: OnceLock<[Regex; 12]> = OnceLock::new();
    let [close_this, close_tab, new_tab, close_app, place_to, place_bare, make_size, remember, forget, recall, close_all, close_others] = W.get_or_init(|| {
        [
            // "close it", "close the top one", "close the app in front", "close whatever is on top":
            // the window in front (the topmost app window, never bungeejump or the taskbar).
            re(r"^(?:close|shut|quit|exit)(?:\s+(?:it|this|that|this one|that one|the top one|the one on top|the one in front|whatever is on top|whatever's on top|what's on top|the top (?:window|app|application|program)|the front (?:window|app|application|program)|the (?:app|window|program) (?:on top|in front)|(?:this|that|the|the current|current|the active|the focused|active|focused) (?:window|app|application|program)|window|app|it down|it now|it up))?$"),
            // "close the stab" / "close tap": how speech-to-text often hears "close the tab".
            re(r"^close\s+(?:(?:this|the|that|current|the current|a|one)\s+)?(?:tab|stab|tap|tabb)$"),
            // "open your tab" is how Whisper often hears "open new tab".
            re(r"^(?:open\s+|start\s+)?(?:a\s+|another\s+|one\s+)?(?:new|your|a new)\s+tab(?:\s+(?:in|on)\s+(?:the\s+)?(?:browser|chrome|edge|firefox|brave))?$"),
            re(r"^(close|shut|quit|exit)\s+(?:the\s+|all\s+(?:the\s+)?)?([a-z0-9][a-z0-9 .+&'-]{0,30}?)(?:\s+(windows?|app|application|completely))?$"),
            re(r"^(?:move|put|snap|place|send|drag|throw)\s+(?:(.+?)\s+)?(?:to|on|into|in|at|onto|over to)\s+(.+?)(?:\s+(?:of|on)\s+(?:the|my)\s+(?:screen|monitor|display))?$"),
            re(r"^(?:snap|move|put)\s+(?:(?:it|this|that|this window|the window)\s+)?((?:top|bottom|upper|lower)?\s*(?:left|right|top|bottom|up|down))$"),
            re(r"^(?:make|resize)\s+(?:it|this|this window|the window|that)\s+(?:to\s+)?(?:a\s+|one\s+)?(quarter|half|third|full screen|fullscreen)(?:\s+(?:of|the)\s+(?:the\s+)?(?:screen|size|monitor))*$"),
            re(r"^(?:remember|note|keep in mind|don't forget|do not forget)\s+(?:that\s+)?(.+)$"),
            re(r"^forget\s+(?:that\s+|about\s+)?(.+)$"),
            re(r"^what do you (?:know|remember)(?: about me)?$|^what have you learned(?: about me)?$"),
            re(r"^(?:close|quit|shut)\s+(?:everything|all|all of them|all (?:the\s+)?(?:windows|apps|applications|programs)|every (?:window|app))(?:\s+(?:that'?s?|which is|that are)\s+open)?$"),
            re(r"^(?:close|quit|shut)\s+(?:all\s+)?(?:the\s+)?(?:other|others|rest)(?:\s+(?:windows|apps|applications|programs|ones))?$|^(?:close|quit)\s+(?:everything|all)\s+(?:else|(?:except|but)\s+(?:this|this one|this window|this app|the top one))$"),
        ]
    });
    if close_all.is_match(s) {
        return Some(Reflex::CloseAll { keep_top: false });
    }
    if close_others.is_match(s) {
        return Some(Reflex::CloseAll { keep_top: true });
    }
    if recall.is_match(s) {
        return Some(Reflex::Recall);
    }
    if let Some(c) = remember.captures(s) {
        let fact = c[1].trim();
        // "remember to call mom" is a reminder, not a fact about the user.
        if fact.starts_with("to ") || fact.split_whitespace().count() < 3 {
            return None;
        }
        return Some(Reflex::Remember(fact.to_string()));
    }
    if let Some(c) = forget.captures(s) {
        return Some(Reflex::Forget(c[1].trim().to_string()));
    }
    if close_this.is_match(s) {
        return Some(Reflex::Close { app: None, all: false });
    }
    if close_tab.is_match(s) {
        return Some(Reflex::CloseTab);
    }
    if new_tab.is_match(s) {
        return Some(Reflex::NewTab);
    }
    if let Some(c) = close_app.captures(s) {
        let app = c[2].trim();
        // Things inside an app ("close this bubble", "close the popup", "close the sidebar"): the
        // planner finds their close button. "this X" / "that X" points at the screen, not an app.
        let bad = ["tab", "tabs", "file", "folder", "document", "door", "deal", "everything", "all", "it all", "account", "popup", "pop",
            "dialog", "menu", "chat", "bubble", "banner", "notification", "notifications", "panel", "sidebar", "side", "box", "modal",
            "overlay", "tooltip", "toast", "ad", "ads", "message", "prompt", "sheet", "drawer", "card", "frame", "layer", "shape",
            "selection", "page", "section", "image", "picture", "video", "player", "thing", "one", "ones", "warning", "error",
            "alert", "offer", "cookie", "cookies", "survey", "form", "search", "bar", "toolbar", "pane", "preview", "tip", "tips"];
        let deictic = ["this", "that", "these", "those", "the"].iter().any(|d| app.starts_with(&format!("{d} ")));
        if app.split_whitespace().count() <= 3 && !app.split_whitespace().any(|w| bad.contains(&w)) && !deictic {
            let all = matches!(&c[1], "quit" | "exit") || c.get(3).is_some_and(|m| m.as_str() == "windows" || m.as_str() == "completely") || s.contains(" all ");
            return Some(Reflex::Close { app: window_words(app), all });
        }
    }
    if let Some(c) = make_size.captures(s) {
        let place = match &c[1] {
            "quarter" => "quarter",
            "half" => "left",
            "third" => "center-third",
            _ => "maximize",
        };
        return Some(Reflex::Place { app: None, place });
    }
    if let Some(c) = place_bare.captures(s) {
        let w = c[1].replace("up", "top").replace("down", "bottom");
        return place_of(&w).map(|place| Reflex::Place { app: None, place });
    }
    if let Some(c) = place_to.captures(s) {
        let place = place_of(&c[2])?;
        let app = c.get(1).and_then(|m| window_words(m.as_str()));
        // "move the file to the left folder": only window words or a short app name.
        if app.as_ref().is_some_and(|a| a.split_whitespace().count() > 3) {
            return None;
        }
        return Some(Reflex::Place { app, place });
    }
    None
}

/// Websites by the names people say. Installed apps win over these ("open WhatsApp" opens the app).
pub const SITES: &[(&str, &str)] = &[
    ("gmail", "https://mail.google.com"), ("google mail", "https://mail.google.com"), ("my email", "https://mail.google.com"),
    ("my mail", "https://mail.google.com"), ("inbox", "https://mail.google.com"), ("g mail", "https://mail.google.com"),
    ("gee mail", "https://mail.google.com"), ("jee mail", "https://mail.google.com"), ("jimail", "https://mail.google.com"),
    ("youtube", "https://www.youtube.com"), ("youtube music", "https://music.youtube.com"), ("google", "https://www.google.com"),
    ("google drive", "https://drive.google.com"), ("drive", "https://drive.google.com"), ("google docs", "https://docs.google.com/document"),
    ("google sheets", "https://docs.google.com/spreadsheets"), ("google slides", "https://docs.google.com/presentation"),
    ("google calendar", "https://calendar.google.com"), ("calendar", "https://calendar.google.com"),
    ("google maps", "https://www.google.com/maps"), ("maps", "https://www.google.com/maps"), ("google meet", "https://meet.google.com"),
    ("google photos", "https://photos.google.com"), ("google keep", "https://keep.google.com"), ("google translate", "https://translate.google.com"),
    ("chatgpt", "https://chatgpt.com"), ("chat gpt", "https://chatgpt.com"), ("claude", "https://claude.ai"), ("gemini", "https://gemini.google.com"),
    ("github", "https://github.com"), ("linkedin", "https://www.linkedin.com"), ("instagram", "https://www.instagram.com"),
    ("facebook", "https://www.facebook.com"), ("twitter", "https://x.com"), ("x", "https://x.com"), ("reddit", "https://www.reddit.com"),
    ("netflix", "https://www.netflix.com"), ("prime video", "https://www.primevideo.com"), ("hotstar", "https://www.hotstar.com"),
    ("jiohotstar", "https://www.hotstar.com"), ("amazon", "https://www.amazon.in"), ("flipkart", "https://www.flipkart.com"),
    ("myntra", "https://www.myntra.com"), ("swiggy", "https://www.swiggy.com"), ("zomato", "https://www.zomato.com"),
    ("whatsapp web", "https://web.whatsapp.com"), ("figma", "https://www.figma.com/files"), ("canva", "https://www.canva.com"),
    ("notion", "https://www.notion.so"), ("wikipedia", "https://en.wikipedia.org"), ("stack overflow", "https://stackoverflow.com"),
    ("irctc", "https://www.irctc.co.in"), ("kite", "https://kite.zerodha.com"), ("zerodha", "https://kite.zerodha.com"),
    ("groww", "https://groww.in"), ("paytm", "https://paytm.com"), ("outlook web", "https://outlook.live.com"),
    ("spotify web", "https://open.spotify.com"), ("excalidraw", "https://excalidraw.com"), ("miro", "https://miro.com/app"),
];

/// Sites with a search page: "search X on youtube".
const SEARCH: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com/results?search_query="), ("google", "https://www.google.com/search?q="),
    ("the web", "https://www.google.com/search?q="), ("amazon", "https://www.amazon.in/s?k="),
    ("flipkart", "https://www.flipkart.com/search?q="), ("wikipedia", "https://en.wikipedia.org/w/index.php?search="),
    ("github", "https://github.com/search?q="), ("google maps", "https://www.google.com/maps/search/"),
    ("maps", "https://www.google.com/maps/search/"), ("swiggy", "https://www.swiggy.com/search?query="),
];

const BROWSERS: &[&str] = &["chrome", "google chrome", "edge", "microsoft edge", "firefox", "brave", "opera", "vivaldi"];

/// The site a spoken name means (exact names; fuzzy matching is left to the caller).
pub fn site(name: &str) -> Option<&'static str> {
    let n = bj_platform::names::normalize(name);
    SITES.iter().find(|(k, _)| bj_platform::names::normalize(k) == n).map(|(_, u)| *u)
}

/// A bare domain or URL ("amazon.in", "https://x.com/home").
fn domain(s: &str) -> Option<String> {
    let d = Regex::new(r"^(?:https?://)?(?:www\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}(?:/\S*)?$").unwrap();
    d.is_match(s).then(|| if s.starts_with("http") { s.to_string() } else { format!("https://{s}") })
}

fn encode(q: &str) -> String {
    let mut o = String::new();
    for b in q.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Web intents: "open gmail in chrome", "open chrome and go to youtube", "go to amazon.in",
/// "search cricket scores on google", "google best biryani near me".
fn web(s: &str) -> Option<Reflex> {
    static W: OnceLock<[Regex; 6]> = OnceLock::new();
    let [in_browser, browser_then, search_on, google, pair, new_tab] = W.get_or_init(|| {
        let b = BROWSERS.join("|");
        [
            re(&format!(r"^(?:open|go to|launch|take me to|visit|browse to|navigate to|load)\s+(?:the\s+)?(.+?)\s+(?:in|on|using|with)\s+(?:the\s+)?({b})(?:\s+browser)?$")),
            re(&format!(r"^(?:open|launch|start)\s+(?:the\s+)?({b})(?:\s+browser)?\s*(?:,|and|then)\s*(?:then\s+)?(?:open|go to|visit|load|navigate to)\s+(?:the\s+)?(.+)$")),
            re(r"^(?:search|look up|find|play)\s+(?:for\s+)?(.+?)\s+(?:on|in|using)\s+(youtube|google maps|google|the web|amazon|flipkart|wikipedia|github|maps|swiggy)$"),
            re(r"^(?:google|search google for|search the web for|search the internet for|google search)\s+(.+)$"),
            // "open gmail and chrome", "open chrome and gmail"
            re(r"^(?:open|launch|start)\s+(?:the\s+)?(.+?)\s+(?:and|with|,)\s+(?:the\s+)?(.+)$"),
            // "open a new tab and go to gmail"
            re(r"^(?:open|start)\s+(?:a\s+)?new\s+tab\s*(?:,|and|then)?\s*(?:then\s+)?(?:go to|open|visit|load|navigate to)\s+(?:the\s+)?(.+)$"),
        ]
    });
    let target = |t: &str| site(t).map(String::from).or_else(|| domain(t));
    let browser = |b: &str| Some(b.trim_start_matches("google ").trim_start_matches("microsoft ").to_string());
    let is_browser = |b: &str| BROWSERS.contains(&b.trim_end_matches(" browser").trim());
    // "gmail in chrome" / "gmail in it" -> ("gmail", Some(chrome))
    let split = |x: &str| -> (String, Option<String>) {
        let x = x.trim();
        for sep in [" in ", " on ", " using "] {
            if let Some(i) = x.rfind(sep) {
                let (a, b) = (&x[..i], x[i + sep.len()..].trim_start_matches("the ").trim());
                if is_browser(b) {
                    return (a.trim().to_string(), browser(b.trim_end_matches(" browser")));
                }
                if b == "it" || b == "there" {
                    return (a.trim().to_string(), None);
                }
            }
        }
        (x.to_string(), None)
    };
    if let Some(c) = new_tab.captures(s) {
        let (t, b) = split(&c[1]);
        return target(&t).map(|url| Reflex::OpenUrl { url, browser: b });
    }
    if let Some(c) = in_browser.captures(s) {
        if let Some(url) = target(c[1].trim()) {
            return Some(Reflex::OpenUrl { url, browser: browser(&c[2]) });
        }
    }
    if let Some(c) = browser_then.captures(s) {
        let (t, b) = split(&c[2]);
        return target(&t).map(|url| Reflex::OpenUrl { url, browser: b.or_else(|| browser(&c[1])) });
    }
    if let Some(c) = pair.captures(s) {
        let (a, b) = (c[1].trim(), c[2].trim());
        let (site_name, br) = if is_browser(b) { (a, b) } else if is_browser(a) { (b, a) } else { ("", "") };
        if !site_name.is_empty() {
            if let Some(url) = target(site_name) {
                return Some(Reflex::OpenUrl { url, browser: browser(br.trim_end_matches(" browser")) });
            }
        }
    }
    if let Some(c) = search_on.captures(s) {
        let base = SEARCH.iter().find(|(k, _)| *k == &c[2])?.1;
        return Some(Reflex::OpenUrl { url: format!("{base}{}", encode(&c[1])), browser: None });
    }
    // "search youtube for arijit singh", "youtube search arijit singh"
    static SF: OnceLock<Regex> = OnceLock::new();
    let sf = SF.get_or_init(|| re(r"^(?:search\s+(?:on\s+|in\s+)?(youtube|google|amazon|flipkart|wikipedia|github)\s+(?:for\s+)?|(youtube|google|amazon|flipkart|wikipedia|github)\s+search\s+(?:for\s+)?)(.+)$"));
    if let Some(c) = sf.captures(s) {
        let site = c.get(1).or(c.get(2))?.as_str();
        if let Some(url) = search_url_for(site, c[3].trim()) {
            return Some(Reflex::OpenUrl { url, browser: None });
        }
    }
    if let Some(c) = google.captures(s) {
        return Some(Reflex::OpenUrl { url: format!("https://www.google.com/search?q={}", encode(&c[1])), browser: None });
    }
    None
}

const SETTINGS: &[(&str, &str)] = &[
    ("bluetooth", "ms-settings:bluetooth"),
    ("bluetooth & devices", "ms-settings:bluetooth"),
    ("devices", "ms-settings:bluetooth"),
    ("wifi", "ms-settings:network-wifi"),
    ("wi-fi", "ms-settings:network-wifi"),
    ("network", "ms-settings:network-status"),
    ("network & internet", "ms-settings:network-status"),
    ("internet", "ms-settings:network-status"),
    ("vpn", "ms-settings:network-vpn"),
    ("proxy", "ms-settings:network-proxy"),
    ("mobile hotspot", "ms-settings:network-mobilehotspot"),
    ("hotspot", "ms-settings:network-mobilehotspot"),
    ("display", "ms-settings:display"),
    ("screen", "ms-settings:display"),
    ("night light", "ms-settings:nightlight"),
    ("sound", "ms-settings:sound"),
    ("audio", "ms-settings:sound"),
    ("notifications", "ms-settings:notifications"),
    ("focus", "ms-settings:quiethours"),
    ("power", "ms-settings:powersleep"),
    ("battery", "ms-settings:batterysaver"),
    ("power & battery", "ms-settings:powersleep"),
    ("storage", "ms-settings:storagesense"),
    ("about", "ms-settings:about"),
    ("system", "ms-settings:display"),
    ("apps", "ms-settings:appsfeatures"),
    ("installed apps", "ms-settings:appsfeatures"),
    ("default apps", "ms-settings:defaultapps"),
    ("startup apps", "ms-settings:startupapps"),
    ("windows update", "ms-settings:windowsupdate"),
    ("update", "ms-settings:windowsupdate"),
    ("updates", "ms-settings:windowsupdate"),
    ("mouse", "ms-settings:mousetouchpad"),
    ("touchpad", "ms-settings:devices-touchpad"),
    ("keyboard", "ms-settings:keyboard"),
    ("printers", "ms-settings:printers"),
    ("printer", "ms-settings:printers"),
    ("personalization", "ms-settings:personalization"),
    ("personalisation", "ms-settings:personalization"),
    ("background", "ms-settings:personalization-background"),
    ("wallpaper", "ms-settings:personalization-background"),
    ("colors", "ms-settings:colors"),
    ("colours", "ms-settings:colors"),
    ("dark mode", "ms-settings:colors"),
    ("themes", "ms-settings:themes"),
    ("lock screen", "ms-settings:lockscreen"),
    ("taskbar", "ms-settings:taskbar"),
    ("accounts", "ms-settings:yourinfo"),
    ("sign-in options", "ms-settings:signinoptions"),
    ("date & time", "ms-settings:dateandtime"),
    ("date and time", "ms-settings:dateandtime"),
    ("time", "ms-settings:dateandtime"),
    ("language", "ms-settings:regionlanguage"),
    ("region", "ms-settings:regionformatting"),
    ("gaming", "ms-settings:gaming-gamebar"),
    ("accessibility", "ms-settings:easeofaccess"),
    ("privacy", "ms-settings:privacy"),
    ("privacy & security", "ms-settings:privacy"),
    ("location", "ms-settings:privacy-location"),
    ("camera", "ms-settings:privacy-webcam"),
    ("microphone", "ms-settings:privacy-microphone"),
];

const BROWSERS_RE: &str = r"(chrome|google chrome|edge|microsoft edge|firefox|brave|opera|vivaldi|the browser|browser)";

/// "go to the tab of Zoho", "go to the tab which says Zoho", "tab in Chrome which is Zoho",
/// "switch to the Gmail tab", "go to Zoho Mail in Chrome", "next tab".
fn tab(s: &str) -> Option<Reflex> {
    static T: OnceLock<[Regex; 5]> = OnceLock::new();
    let [of, named, in_browser, go_in, step] = T.get_or_init(|| {
        let b = BROWSERS_RE;
        let rel = r"(?:of|for|with|which|that|where|called|named|titled|showing|saying|having)(?:\s+(?:says|is|shows|has|reads|it says|is called|is named|has the))?";
        [
            re(&format!(r"^(?:(?:go|switch|move|jump|take me|bring me|change)\s+(?:back\s+)?to\s+)?(?:the\s+)?(?:tab|tap)\s*,?\s+{rel}\s+(.+?)(?:\s+(?:in|on)\s+(?:the\s+)?{b})?$")),
            re(&format!(r"^(?:(?:go|switch|move|jump|change)\s+(?:back\s+)?to|open|show me|show|bring up|find)\s+(?:the\s+|my\s+)?(.+?)\s+(?:tab|tap)(?:\s+(?:in|on)\s+(?:the\s+)?{b})?$")),
            re(&format!(r"^(?:(?:go|switch|move|jump)\s+(?:back\s+)?to\s+)?(?:the\s+|a\s+)?(?:tab|tap)\s+(?:in|on)\s+(?:the\s+)?{b}\s*,?\s+{rel}\s+(.+)$")),
            re(&format!(r"^(?:go|switch|jump|take me|change)\s+(?:back\s+)?to\s+(?:the\s+|my\s+)?(.+?)\s+(?:in|on)\s+(?:the\s+)?{b}$")),
            re(r"^(?:go\s+to\s+|switch\s+to\s+|open\s+)?(?:the\s+)?(next|previous|last|prior)\s+tab$"),
        ]
    });
    let clean = |w: &str| w.trim().trim_matches(|c: char| c == ',' || c == '"').trim_start_matches("the ").trim().to_string();
    let browser = |m: Option<regex::Match>| m.map(|m| m.as_str().replace("google ", "").replace("microsoft ", "").replace("the ", "")).filter(|b| b != "browser");
    if let Some(c) = step.captures(s) {
        let key = if &c[1] == "next" { "ctrl+tab" } else { "ctrl+shift+tab" };
        return Some(Reflex::Nav { key, times: 1 });
    }
    let (what, b) = if let Some(c) = of.captures(s) {
        (clean(&c[1]), browser(c.get(2)))
    } else if let Some(c) = in_browser.captures(s) {
        (clean(&c[2]), browser(c.get(1)))
    } else if let Some(c) = named.captures(s) {
        (clean(&c[1]), browser(c.get(2)))
    } else if let Some(c) = go_in.captures(s) {
        (clean(&c[1]), browser(c.get(2)))
    } else {
        return None;
    };
    if what.is_empty() || what.split_whitespace().count() > 6 || domain(&what).is_some()
        || matches!(what.as_str(), "new" | "a new" | "another" | "this" | "that" | "it" | "other" | "top" | "bottom" | "your" | "a" | "one" | "my" | "your new" | "a blank" | "blank" | "empty")
        || what.split_whitespace().any(|w| matches!(w, "first" | "second" | "third" | "fourth" | "fifth" | "last" | "next" | "previous")) {
        return None;
    }
    Some(Reflex::Tab { what, browser: b })
}

fn count_word(w: &str) -> Option<u32> {
    Some(match w {
        "a" | "an" | "one" | "once" | "1" => 1,
        "two" | "twice" | "2" | "to" | "too" => 2,
        "three" | "thrice" | "3" => 3,
        "four" | "4" => 4,
        "five" | "5" => 5,
        w => w.parse().ok().filter(|n| (1..=10).contains(n))?,
    })
}

/// "go back", "back", "go back twice", "go back 2 pages", "previous page", "go forward", "refresh".
/// One press each: never the site's home page, never the planner (which may press Back again to
/// "check").
fn nav(s: &str) -> Option<Reflex> {
    static N: OnceLock<[Regex; 3]> = OnceLock::new();
    let [back, fwd, reload] = N.get_or_init(|| {
        [
            // "go bank" is how Whisper often hears a short "go back".
            re(r"^(?:(?:go|navigate|take me|move|step|jump)\s+)?(?:back|bank)(?:wards?)?(?:\s+(?:in|on)\s+(?:the\s+)?(?:browser|chrome|edge|firefox|brave|tab|page))?(?:\s+(once|twice|thrice|a|an|one|two|to|too|three|four|five|\d+)(?:\s+(?:more\s+)?(?:page|pages|time|times|step|steps))?)?$|^(?:go\s+(?:back\s+)?to\s+(?:the\s+)?|open\s+(?:the\s+)?)?(?:previous|last|prior)\s+page$"),
            re(r"^(?:(?:go|navigate|move|step)\s+)?forwards?(?:\s+(?:in|on)\s+(?:the\s+)?(?:browser|chrome|edge|firefox|brave|tab|page))?(?:\s+(once|twice|thrice|a|an|one|two|to|too|three|four|five|\d+)(?:\s+(?:more\s+)?(?:page|pages|time|times|step|steps))?)?$"),
            re(r"^(?:refresh|reload)(?:\s+(?:it|this|that|the|this page|the page|that page|page|the tab|this tab|tab|the site|the website))?$"),
        ]
    });
    if s == "bank" || s == "back off" {
        return None;
    }
    if let Some(c) = back.captures(s) {
        let times = c.get(1).map_or(Some(1), |m| count_word(m.as_str()))?;
        return Some(Reflex::Nav { key: "alt+left", times });
    }
    if let Some(c) = fwd.captures(s) {
        let times = c.get(1).map_or(Some(1), |m| count_word(m.as_str()))?;
        return Some(Reflex::Nav { key: "alt+right", times });
    }
    if reload.is_match(s) {
        return Some(Reflex::Nav { key: "f5", times: 1 });
    }
    keys(s)
}

/// Plain keyboard commands for the front window.
fn keys(s: &str) -> Option<Reflex> {
    static K: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let table = K.get_or_init(|| {
        [
            (r"^(?:scroll|page|go)\s+down(?:\s+(?:a\s+)?(?:bit|little|page|more))?$", "pagedown"),
            (r"^(?:scroll|page|go)\s+up(?:\s+(?:a\s+)?(?:bit|little|page|more))?$", "pageup"),
            (r"^(?:scroll|go|jump|take me)\s+(?:back\s+)?(?:up\s+)?to\s+(?:the\s+)?(?:very\s+)?top(?:\s+of\s+(?:the|this)\s+page)?$|^(?:scroll\s+to\s+)?top of (?:the|this) page$", "ctrl+home"),
            (r"^(?:scroll|go|jump|take me)\s+(?:down\s+)?to\s+(?:the\s+)?(?:very\s+)?(?:bottom|end)(?:\s+of\s+(?:the|this)\s+page)?$|^(?:scroll\s+to\s+)?(?:bottom|end) of (?:the|this) page$", "ctrl+end"),
            (r"^zoom\s+in(?:\s+(?:a\s+)?(?:bit|little|more))?$|^make (?:it|this|the text|text) bigger$", "ctrl+plus"),
            (r"^zoom\s+out(?:\s+(?:a\s+)?(?:bit|little|more))?$|^make (?:it|this|the text|text) smaller$", "ctrl+minus"),
            (r"^(?:reset\s+(?:the\s+)?zoom|actual size|zoom\s+(?:to\s+)?100(?:\s*%|\s+percent)?)$", "ctrl+0"),
            (r"^(?:re-?open|restore|bring back)\s+(?:the\s+)?(?:last\s+|closed\s+|last closed\s+)?tab(?:\s+(?:i|that i)\s+closed)?$|^undo close tab$", "ctrl+shift+t"),
            (r"^(?:open\s+)?(?:a\s+)?new\s+(?:browser\s+)?window$", "ctrl+n"),
            (r"^(?:open\s+)?(?:an?\s+)?(?:new\s+)?(?:incognito|private|inprivate)(?:\s+(?:window|tab|mode))?$", "ctrl+shift+n"),
            (r"^(?:switch|change)\s+(?:the\s+)?tabs?$", "ctrl+tab"),
            (r"^(?:copy|copy (?:it|this|that|the selection|selection))$", "ctrl+c"),
            (r"^(?:paste|paste (?:it|this|that|here))$", "ctrl+v"),
            (r"^(?:cut|cut (?:it|this|that))$", "ctrl+x"),
            (r"^undo(?:\s+(?:it|this|that))?$", "ctrl+z"),
            (r"^redo(?:\s+(?:it|this|that))?$", "ctrl+y"),
            (r"^select\s+(?:all|everything)$", "ctrl+a"),
            (r"^(?:take|grab|capture)\s+(?:a\s+)?(?:screenshot|screen shot|snip|screen grab)$|^screenshot$", "win+shift+s"),
            (r"^(?:save|save (?:it|this|the file|this file))$", "ctrl+s"),
            (r"^(?:(?:press|hit|tap|push)\s+)?(?:the\s+)?(?:enter|return)(?:\s+key)?$", "enter"),
            (r"^(?:(?:press|hit|tap|push)\s+)?(?:the\s+)?(?:escape|esc)(?:\s+key)?$", "escape"),
            (r"^(?:press|hit|tap)\s+(?:the\s+)?(?:space|spacebar|space bar)(?:\s+key)?$", "space"),
            (r"^(?:press|hit|tap)\s+(?:the\s+)?tab(?:\s+key)?$", "tab"),
            (r"^(?:press|hit|tap)\s+(?:the\s+)?backspace(?:\s+key)?$", "backspace"),
            (r"^(?:show|go to)\s+(?:the\s+)?desktop$|^minimi[sz]e\s+(?:everything|all|all (?:the\s+)?windows)$", "win+d"),
        ]
        .into_iter()
        .map(|(p, k)| (re(p), k))
        .collect()
    });
    if let Some((_, k)) = table.iter().find(|(r, _)| r.is_match(s)) {
        return Some(Reflex::Nav { key: k, times: 1 });
    }
    // "go to tab 2", "second tab", "switch to the third tab", "last tab"
    static N: OnceLock<Regex> = OnceLock::new();
    let n = N.get_or_init(|| re(r"^(?:(?:go|switch|jump|move)\s+to\s+|open\s+)?(?:the\s+)?(?:tab\s+(?:number\s+)?(\d|one|two|three|four|five|six|seven|eight)|(first|second|third|fourth|fifth|sixth|seventh|eighth|last)\s+tab)$"));
    if let Some(c) = n.captures(s) {
        let w = c.get(1).or(c.get(2))?.as_str();
        let k = match w {
            "1" | "one" | "first" => "ctrl+1",
            "2" | "two" | "second" => "ctrl+2",
            "3" | "three" | "third" => "ctrl+3",
            "4" | "four" | "fourth" => "ctrl+4",
            "5" | "five" | "fifth" => "ctrl+5",
            "6" | "six" | "sixth" => "ctrl+6",
            "7" | "seven" | "seventh" => "ctrl+7",
            "8" | "eight" | "eighth" => "ctrl+8",
            "last" => "ctrl+9",
            _ => return None,
        };
        return Some(Reflex::Nav { key: k, times: 1 });
    }
    // "search for arijit singh songs", "search arijit singh": the current site's search.
    static S: OnceLock<Regex> = OnceLock::new();
    let srch = S.get_or_init(|| re(r"^(?:search|look up|search up)\s+(?:for\s+)?(.+?)(?:\s+(?:here|on this site|on this page|in this tab))?$"));
    if let Some(c) = srch.captures(s) {
        let q = c[1].trim();
        // "search youtube for x" / "search for x on youtube" are handled by `web`.
        if !q.is_empty() && q.split_whitespace().count() <= 12 && !q.contains(" on ") && !q.contains(" in ") && !q.starts_with("youtube ") && !q.starts_with("google ") {
            return Some(Reflex::SearchHere(q.to_string()));
        }
    }
    None
}

/// The site search URL for a page title's site ("(63) HTX Studio - YouTube" -> YouTube's).
pub fn search_url_for(site_name: &str, q: &str) -> Option<String> {
    SEARCH.iter().find(|(k, _)| *k == site_name).map(|(_, b)| format!("{b}{}", encode(q)))
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

struct Patterns {
    settings: Regex,
    settings_for: Regex,
    open: Regex,
    switch: Regex,
    vol_step: Regex,
    vol_set: Regex,
    mute: Regex,
    play: Regex,
    next: Regex,
    prev: Regex,
    window: Regex,
}

fn pats() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        settings: re(r"^(?:open|show|go to|take me to|bring up)\s+(?:the\s+)?(?:windows\s+)?(.+?)\s+(?:settings|settings page|page in settings)$"),
        settings_for: re(r"^(?:open|show|go to)\s+(?:the\s+)?settings\s+(?:for|page for)\s+(?:the\s+)?(.+)$"),
        open: re(r"^(?:open|launch|start|run|bring up)\s+(?:the\s+)?([a-z0-9][a-z0-9 .+&'-]{0,40}?)(?:\s+app)?$"),
        switch: re(r"^(?:switch to|go to|focus|show me|bring)\s+(?:the\s+)?([a-z0-9][a-z0-9 .+&'-]{0,40}?)(?:\s+app|\s+window)?(?:\s+to the front)?$"),
        vol_step: re(r"^(?:turn\s+(?:the\s+)?|make it\s+)?(?:volume|sound)?\s*(up|down|louder|quieter|softer)(?:\s+(?:the\s+)?(?:volume|sound))?(?:\s+by\s+(\d{1,3})\s*%?)?$"),
        vol_set: re(r"^(?:set|change|put)\s+(?:the\s+)?(?:volume|sound)\s+(?:to|at)\s+(\d{1,3})\s*(?:%|percent)?$"),
        mute: re(r"^(mute|unmute)(?:\s+(?:the\s+)?(?:sound|volume|audio|speakers|computer|pc))?$"),
        play: re(r"^(?:play|pause|resume|play/pause|play pause|toggle playback|stop the music)(?:\s+(?:the\s+)?(?:music|media|song|track|playback))?$"),
        next: re(r"^(?:next|skip)(?:\s+(?:the\s+)?(?:track|song))?$|^skip (?:this )?(?:track|song)$|^play (?:the )?next (?:track|song)$"),
        prev: re(r"^(?:previous|prev|last|back)(?:\s+(?:the\s+)?(?:track|song))?$|^play (?:the )?previous (?:track|song)$"),
        window: re(r"^(minimi[sz]e|maximi[sz]e|restore)(?:\s+(?:it|this|the|current|that))?(?:\s+(?:window|app))?$"),
    })
}

/// "close orbit player", "close quill sketch and orbit player", "quit A, B and C": the app names
/// of a close request the rules above leave to the planner (a name with a word like "player" in
/// it, or several names). The caller acts only if every name is an open app (see
/// [`names_open_app`]). Returns (names, all windows of each).
pub fn close_names(intent: &str) -> Option<(Vec<String>, bool)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| re(r"^(close|shut|quit|exit)\s+(?:the\s+|both\s+|all\s+(?:the\s+)?)?(.+?)(?:\s+(windows?|apps?|completely))?$"));
    let s = intent.trim().trim_end_matches(['.', '!']).to_lowercase();
    let c = r.captures(&s)?;
    let all = matches!(&c[1], "quit" | "exit") || c.get(3).is_some_and(|m| m.as_str().starts_with("window") || m.as_str() == "completely");
    let list = c[2].replace(", and ", ",").replace(" and ", ",");
    let mut names = vec![];
    for n in list.split(',') {
        let n = n.trim().trim_start_matches("the ").trim();
        if ["this ", "that ", "these ", "those "].iter().any(|d| n.starts_with(d)) {
            return None;
        }
        let n = window_words(n)?;
        if n.split_whitespace().count() > 3 {
            return None;
        }
        names.push(n);
    }
    (!names.is_empty()).then_some((names, all))
}

/// Is `name` the app of an open window: its process ("spotify" for Spotify.exe) or the app part
/// of its title ("Doc1 - Orbit Player", "Media Player")? Not a word inside a page's title
/// ("Chat | Microsoft Teams" is not "chat").
pub fn names_open_app(name: &str, title: &str, process: &str) -> bool {
    let n = name.trim().to_lowercase();
    let proc = process.to_lowercase();
    let proc = proc.trim_end_matches(".exe");
    let t = title.to_lowercase();
    let seg = t.rsplit(['-', '|', '\u{2014}', '\u{2013}']).next().unwrap_or("").trim().to_string();
    !n.is_empty() && (proc == n.replace(' ', "") || t.trim() == n || seg == n || seg.ends_with(&format!(" {n}")))
}

/// Verbs a new step of a spoken series starts with ("open Paint and then draw a house").
const STEP_VERBS: &[&str] = &["open", "launch", "start", "close", "quit", "exit", "go", "switch", "search", "play", "pause",
    "resume", "type", "write", "press", "hit", "click", "tap", "select", "scroll", "zoom", "minimize", "minimise", "maximize",
    "maximise", "mute", "unmute", "volume", "turn", "take", "save", "copy", "paste", "undo", "redo", "refresh", "reload",
    "move", "put", "snap", "draw", "create", "make", "add", "set", "change", "show", "find", "navigate", "visit", "send",
    "compose", "reply", "delete", "remove", "clear", "rename", "align", "new", "skip", "next", "previous"];

/// Split a spoken series into its steps: "open Paint and then draw a house" -> ["open Paint",
/// "draw a house"]; "close it, then open Chrome" -> ["close it", "open Chrome"]. A split happens
/// only where the next part starts with an action word, so "search for salt and pepper" and
/// "draw a house, a tree and a garden" stay whole. One step: a vec of one.
pub fn split_series(intent: &str) -> Vec<String> {
    let text = intent.trim().trim_end_matches(['.', '!']);
    // Cut points: ", then", "and then", "then", "and", "after that", "next", ";" and sentence ends.
    let lower = text.to_lowercase();
    let mut cuts: Vec<(usize, usize)> = vec![]; // (start of separator, start of next part)
    let seps = [", and then ", " and then ", ", then ", "; then ", ". then ", " then ", ", and ", " and ", "; ", ". ", ", after that ", " after that ", " and after that "];
    let mut i = 0;
    while i < lower.len() {
        let mut hit = None;
        for sep in seps {
            if lower[i..].starts_with(sep) {
                hit = Some(sep.len());
                break;
            }
        }
        if let Some(n) = hit {
            let next = &lower[i + n..];
            let first = next.split(|c: char| !c.is_alphanumeric() && c != '\'').find(|w| !w.is_empty()).unwrap_or("");
            if STEP_VERBS.contains(&first) {
                cuts.push((i, i + n));
                i += n;
                continue;
            }
        }
        i += lower[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    let mut out = vec![];
    let mut from = 0;
    for (a, b) in cuts {
        out.push(text[from..a].trim().trim_end_matches(',').trim().to_string());
        from = b;
    }
    out.push(text[from..].trim().to_string());
    out.retain(|p| !p.is_empty());
    if out.len() < 2 {
        return vec![intent.trim().to_string()];
    }
    out
}

/// Words that mean the intent is more than one simple action.
fn compound(s: &str) -> bool {
    s.contains(" and ") || s.contains(" then ") || s.contains(',') || s.contains(';')
}

pub fn parse(intent: &str) -> Option<Reflex> {
    match parse_lower(intent) {
        // Keep the user's capitals in a remembered fact ("Acme", not "acme").
        Some(Reflex::Remember(f)) => {
            let orig = intent.trim().trim_end_matches(['.', '!', '?']);
            let at = orig.to_lowercase().rfind(&f).filter(|i| orig.is_char_boundary(*i) && orig.len() >= i + f.len());
            Some(Reflex::Remember(at.map(|i| orig[i..i + f.len()].to_string()).unwrap_or(f)))
        }
        r => r,
    }
}

fn parse_lower(intent: &str) -> Option<Reflex> {
    let s = intent.trim().trim_end_matches(['.', '!', '?']).to_lowercase();
    let s = s.trim_start_matches("please ").trim_end_matches(" please").trim().to_string();
    if s.is_empty() {
        return None;
    }
    if s != "undo close tab" {
        if let Some(h) = history(&s) {
            return Some(h);
        }
    }
    if let Some(n) = nav(&s) {
        return Some(n);
    }
    if let Some(t) = tab(&s) {
        return Some(t);
    }
    if let Some(w) = web(&s) {
        return Some(w);
    }
    if compound(&s) {
        return None;
    }
    if let Some(r) = windows_and_memory(&s) {
        return Some(r);
    }
    // "go to amazon.in", "open youtube.com"
    if let Some(c) = re(r"^(?:open|go to|visit|browse to|navigate to|load)\s+(\S+)$").captures(&s) {
        if let Some(url) = domain(&c[1]) {
            return Some(Reflex::OpenUrl { url, browser: None });
        }
    }
    let p = pats();
    if let Some(c) = p.settings.captures(&s).or_else(|| p.settings_for.captures(&s)) {
        let page = c[1].trim().to_string();
        if let Some((_, uri)) = SETTINGS.iter().find(|(k, _)| *k == page) {
            return Some(Reflex::Settings { page, uri: uri.to_string() });
        }
        return None;
    }
    if let Some(c) = p.vol_set.captures(&s) {
        let n: u32 = c[1].parse().ok()?;
        return (n <= 100).then_some(Reflex::VolumeSet(n));
    }
    if let Some(c) = p.vol_step.captures(&s) {
        // Bare "up"/"down" with no volume word is too vague.
        if !(s.contains("volume") || s.contains("sound") || s.contains("louder") || s.contains("quieter") || s.contains("softer")) {
            return None;
        }
        let up = matches!(&c[1], "up" | "louder");
        let points = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(10).min(100);
        return Some(Reflex::VolumeStep { up, points });
    }
    if let Some(c) = p.mute.captures(&s) {
        return Some(Reflex::Mute(&c[1] == "mute"));
    }
    if p.next.is_match(&s) {
        return Some(Reflex::Media("media_next"));
    }
    if p.prev.is_match(&s) {
        return Some(Reflex::Media("media_prev"));
    }
    if p.play.is_match(&s) {
        return Some(Reflex::Media("media_play_pause"));
    }
    if let Some(c) = p.window.captures(&s) {
        let st = if c[1].starts_with("minimi") {
            "minimize"
        } else if c[1].starts_with("maximi") {
            "maximize"
        } else {
            "restore"
        };
        return Some(Reflex::Window(st));
    }
    if s == "open settings" || s == "settings" {
        return Some(Reflex::Settings { page: "home".into(), uri: "ms-settings:".into() });
    }
    if let Some(c) = p.switch.captures(&s) {
        let app = c[1].trim().to_string();
        // "bring in a status bar", "bring the logo here": making something, not a window to show.
        let bring_thing = s.starts_with("bring ") && !s.ends_with("to the front");
        let filler = ["in", "on", "a", "an", "some", "me", "it", "this", "that", "here", "back"];
        let first = app.split_whitespace().next().unwrap_or("");
        if app.split_whitespace().count() <= 4 && !app.contains("settings") && !bring_thing && !filler.contains(&first) {
            return Some(Reflex::SwitchTo(app));
        }
    }
    if let Some(c) = p.open.captures(&s) {
        let app = c[1].trim().to_string();
        // "open the file report.docx", "open a new tab": not an app name.
        let bad = ["file", "folder", "tab", "new", "document", "link", "page", "window", "settings"];
        let relation = [" in ", " on ", " with ", " from ", " for ", " to "].iter().any(|r| format!(" {app} ").contains(r));
        if app.split_whitespace().count() <= 4 && !app.split_whitespace().any(|w| bad.contains(&w)) && !app.contains('.') && !relation {
            return Some(Reflex::Open(app));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses() {
        assert_eq!(parse("Open Notepad"), Some(Reflex::Open("notepad".into())));
        assert_eq!(parse("bring in status bar"), None);
        assert_eq!(parse("bring the logo here"), None);
        assert_eq!(parse("bring chrome to the front"), Some(Reflex::SwitchTo("chrome".into())));
        assert_eq!(parse("let's play rock paper scissors"), None);
        let url = |u: &str, b: Option<&str>| Some(Reflex::OpenUrl { url: u.into(), browser: b.map(String::from) });
        assert_eq!(parse("open gmail in chrome"), url("https://mail.google.com", Some("chrome")));
        assert_eq!(parse("open gmail and chrome"), url("https://mail.google.com", Some("chrome")));
        assert_eq!(parse("open chrome and gmail"), url("https://mail.google.com", Some("chrome")));
        assert_eq!(parse("open chrome and open gmail in chrome"), url("https://mail.google.com", Some("chrome")));
        assert_eq!(parse("open a new tab and go to gmail"), url("https://mail.google.com", None));
        assert_eq!(parse("open new tab then open youtube in edge"), url("https://www.youtube.com", Some("edge")));
        assert_eq!(parse("open g mail"), Some(Reflex::Open("g mail".into())));
        assert!(!matches!(parse("open whatsapp and send hi to amma"), Some(Reflex::OpenUrl { .. })));
        assert_eq!(parse("Open Chrome and open Gmail."), url("https://mail.google.com", Some("chrome")));
        assert_eq!(parse("open chrome and go to youtube"), url("https://www.youtube.com", Some("chrome")));
        assert_eq!(parse("go to amazon.in"), url("https://amazon.in", None));
        assert_eq!(parse("search cricket score on google"), url("https://www.google.com/search?q=cricket+score", None));
        assert_eq!(parse("search for arijit singh songs on youtube"), url("https://www.youtube.com/results?search_query=arijit+singh+songs", None));
        assert_eq!(parse("google biryani near me"), url("https://www.google.com/search?q=biryani+near+me", None));
        assert_eq!(parse("open the report in chrome"), None, "not a site: the planner's");
        assert_eq!(parse("open gmail"), Some(Reflex::Open("gmail".into())), "app or site is decided by the executor");
        assert_eq!(parse("open the calculator app"), Some(Reflex::Open("calculator".into())));
        assert_eq!(parse("switch to Paint"), Some(Reflex::SwitchTo("paint".into())));
        assert!(matches!(parse("Open Bluetooth settings"), Some(Reflex::Settings { .. })));
        assert!(matches!(parse("go to the display settings"), Some(Reflex::Settings { .. })));
        assert_eq!(parse("set volume to 30%"), Some(Reflex::VolumeSet(30)));
        assert_eq!(parse("volume up"), Some(Reflex::VolumeStep { up: true, points: 10 }));
        assert_eq!(parse("turn the volume down by 20"), Some(Reflex::VolumeStep { up: false, points: 20 }));
        assert_eq!(parse("mute"), Some(Reflex::Mute(true)));
        assert_eq!(parse("Unmute the sound"), Some(Reflex::Mute(false)));
        assert_eq!(parse("next track"), Some(Reflex::Media("media_next")));
        assert_eq!(parse("pause the music"), Some(Reflex::Media("media_play_pause")));
        assert_eq!(parse("maximize this window"), Some(Reflex::Window("maximize")));
        let close = |app: Option<&str>, all: bool| Some(Reflex::Close { app: app.map(String::from), all });
        assert_eq!(parse("close it"), close(None, false));
        assert_eq!(parse("Close this window."), close(None, false));
        assert_eq!(parse("close the chrome window"), close(Some("chrome"), false));
        assert_eq!(parse("quit spotify"), close(Some("spotify"), true));
        assert_eq!(parse("close this tab"), Some(Reflex::CloseTab));
        assert_eq!(parse("open new tab"), Some(Reflex::NewTab));
        let back = |n| Some(Reflex::Nav { key: "alt+left", times: n });
        assert_eq!(parse("Go back."), back(1));
        assert_eq!(parse("go bank"), back(1));
        assert_eq!(parse("back"), back(1));
        assert_eq!(parse("go back once"), back(1));
        assert_eq!(parse("go back a page"), back(1));
        assert_eq!(parse("go back twice"), back(2));
        assert_eq!(parse("go back 3 pages"), back(3));
        assert_eq!(parse("go back two times"), back(2));
        assert_eq!(parse("previous page"), back(1));
        assert_eq!(parse("go to the previous page"), back(1));
        assert_eq!(parse("go back in chrome"), back(1));
        assert_eq!(parse("go forward"), Some(Reflex::Nav { key: "alt+right", times: 1 }));
        assert_eq!(parse("Refresh the page."), Some(Reflex::Nav { key: "f5", times: 1 }));
        assert_eq!(parse("reload"), Some(Reflex::Nav { key: "f5", times: 1 }));
        assert_eq!(parse("go back to the search results"), None);
        let tab = |w: &str, b: Option<&str>| Some(Reflex::Tab { what: w.into(), browser: b.map(String::from) });
        assert_eq!(parse("Go to Zoho Mail in Chrome."), tab("zoho mail", Some("chrome")));
        assert_eq!(parse("Go to the tab of Jokunho."), tab("jokunho", None));
        assert_eq!(parse("go to the tab which says joho"), tab("joho", None));
        assert_eq!(parse("Tab in Chrome, which is Jovo."), tab("jovo", Some("chrome")));
        assert_eq!(parse("switch to the gmail tab"), tab("gmail", None));
        assert_eq!(parse("go to the youtube tab in edge"), tab("youtube", Some("edge")));
        assert_eq!(parse("next tab"), Some(Reflex::Nav { key: "ctrl+tab", times: 1 }));
        assert_eq!(parse("go to the previous tab"), Some(Reflex::Nav { key: "ctrl+shift+tab", times: 1 }));
        assert!(!matches!(parse("go to new tab"), Some(Reflex::Tab { .. })));
        assert_eq!(parse("open new tab"), Some(Reflex::NewTab));
        assert_eq!(parse("open the zoho tab"), tab("zoho", None));
        assert_eq!(parse("show me the gmail tab"), tab("gmail", None));
        let key = |k| Some(Reflex::Nav { key: k, times: 1 });
        assert_eq!(parse("scroll down"), key("pagedown"));
        assert_eq!(parse("go to the top"), key("ctrl+home"));
        assert_eq!(parse("zoom in"), key("ctrl+plus"));
        assert_eq!(parse("go to the second tab"), key("ctrl+2"));
        assert_eq!(parse("go to tab 3"), key("ctrl+3"));
        assert_eq!(parse("reopen closed tab"), key("ctrl+shift+t"));
        let h = |x: Hist| Some(Reflex::History(x));
        assert_eq!(parse("Undo."), h(Hist::Undo(1)));
        assert_eq!(parse("undo that"), h(Hist::Undo(1)));
        assert_eq!(parse("undo the last two things"), h(Hist::Undo(2)));
        assert_eq!(parse("undo twice"), h(Hist::Undo(2)));
        assert_eq!(parse("revert what you just did"), h(Hist::Undo(1)));
        assert_eq!(parse("undo close tab"), key("ctrl+shift+t"));
        assert_eq!(parse("Open it again."), h(Hist::Reopen));
        assert_eq!(parse("reopen it"), h(Hist::Reopen));
        assert_eq!(parse("bring it back"), h(Hist::Reopen));
        assert_eq!(parse("reopen the window"), h(Hist::Reopen));
        assert_eq!(parse("restore what I closed"), h(Hist::Reopen));
        assert_eq!(parse("restore this window"), Some(Reflex::Window("restore")));
        assert_eq!(parse("redo"), h(Hist::Redo));
        assert_eq!(parse("do it again"), h(Hist::Again));
        assert_eq!(parse("repeat that"), h(Hist::Again));
        assert_eq!(parse("one more time"), h(Hist::Again));
        assert_eq!(parse("open spotify again"), parse("open spotify again"));
        assert_ne!(parse("open spotify"), h(Hist::Reopen));
        assert_eq!(parse("close tab"), Some(Reflex::CloseTab));
        assert_eq!(parse("Search for Arjit Singh songs."), Some(Reflex::SearchHere("arjit singh songs".into())));
        assert_eq!(parse("search youtube for arijit singh"), Some(Reflex::OpenUrl { url: "https://www.youtube.com/results?search_query=arijit+singh".into(), browser: None }));
        assert_eq!(parse("play arijit singh songs on youtube"), Some(Reflex::OpenUrl { url: "https://www.youtube.com/results?search_query=arijit+singh+songs".into(), browser: None }));
        assert_eq!(parse("search for the report in downloads"), None);
        assert_eq!(parse("go back 50 pages"), None);
        assert_ne!(parse("go to bank of america"), back(1));
        assert_eq!(parse("Open your tab."), Some(Reflex::NewTab));
        assert_eq!(parse("new tab in chrome"), Some(Reflex::NewTab));
        assert_eq!(parse("open a new tab and search cats"), None);
        assert_eq!(parse("close the file"), None);
        let place = |app: Option<&str>, p: &'static str| Some(Reflex::Place { app: app.map(String::from), place: p });
        assert_eq!(parse("move this window to a quarter of the screen"), place(None, "quarter"));
        assert_eq!(parse("move it to the top right corner"), place(None, "top-right"));
        assert_eq!(parse("put chrome on the left half of the screen"), place(Some("chrome"), "left"));
        assert_eq!(parse("move the window to the other monitor"), place(None, "next-monitor"));
        assert_eq!(parse("snap left"), place(None, "left"));
        assert_eq!(parse("make it a quarter of the screen"), place(None, "quarter"));
        assert_eq!(parse("move notepad to the bottom left"), place(Some("notepad"), "bottom-left"));
        assert_eq!(parse("remember that my brand is Acme"), Some(Reflex::Remember("my brand is Acme".into())));
        assert_eq!(parse("remember to call mom"), None);
        assert_eq!(parse("forget my brand"), Some(Reflex::Forget("my brand".into())));
        assert_eq!(parse("what do you know about me?"), Some(Reflex::Recall));
        assert_eq!(parse("move the file to the left folder"), None);
        // Not reflexes:
        assert_eq!(parse("Open Notepad, type hello and save it"), None);
        assert_eq!(parse("open the file report.docx"), None);
        assert_eq!(parse("open a new tab"), Some(Reflex::NewTab));
        assert_eq!(parse("open the frobnicator settings"), None);
        assert_eq!(parse("up"), None);
    }

    /// "Close" in all the ways people say it: the window on top, an app by name (even misheard),
    /// a tab, things inside an app (for the planner), everything.
    #[test]
    fn closing() {
        let top = Some(Reflex::Close { app: None, all: false });
        for s in ["close it", "Close it.", "close this", "close that", "close", "close the window", "close this window", "close the app",
            "close this app", "close the top one", "close the top window", "close the top app", "close the one on top", "close the front window",
            "close whatever is on top", "close the app on top", "close the current window", "close the active window", "close it down", "quit it",
            "close this one", "close the focused window", "shut it"] {
            assert_eq!(parse(s), top, "{s}");
        }
        for s in ["close the tab", "close this tab", "close tab", "close the stab", "close tap", "close the current tab"] {
            assert_eq!(parse(s), Some(Reflex::CloseTab), "{s}");
        }
        let app = |a: &str, all: bool| Some(Reflex::Close { app: Some(a.into()), all });
        assert_eq!(parse("close chrome"), app("chrome", false));
        assert_eq!(parse("close the chrome window"), app("chrome", false));
        assert_eq!(parse("close paint"), app("paint", false));
        assert_eq!(parse("quit chrome"), app("chrome", true));
        assert_eq!(parse("close all chrome windows"), app("chrome", true));
        // Inside an app: the planner finds the close button.
        for s in ["close this bubble", "close the popup", "close this pop up", "close the dialog", "close the sidebar", "close the notification",
            "close that banner", "close the menu", "close the chat", "close this file", "close the one behind it", "close the ad", "close the cookie banner",
            "close this frame", "close the search bar", "close the preview"] {
            assert_eq!(parse(s), None, "{s}");
        }
        for s in ["close everything", "close all windows", "close all the apps", "close all", "quit everything", "close all of them", "close every window"] {
            assert_eq!(parse(s), Some(Reflex::CloseAll { keep_top: false }), "{s}");
        }
        for s in ["close the other windows", "close the others", "close all other windows", "close everything else", "close everything except this",
            "close all but this one", "close the rest"] {
            assert_eq!(parse(s), Some(Reflex::CloseAll { keep_top: true }), "{s}");
        }
    }

    #[test]
    fn keys() {
        let k = |key: &'static str| Some(Reflex::Nav { key, times: 1 });
        assert_eq!(parse("enter"), k("enter"));
        assert_eq!(parse("Enter."), k("enter"));
        assert_eq!(parse("press enter"), k("enter"));
        assert_eq!(parse("hit return"), k("enter"));
        assert_eq!(parse("escape"), k("escape"));
        assert_eq!(parse("press esc"), k("escape"));
        assert_eq!(parse("press tab"), k("tab"));
        assert_eq!(parse("press space"), k("space"));
        assert_eq!(parse("show desktop"), k("win+d"));
        assert_eq!(parse("minimize everything"), k("win+d"));
        assert_eq!(parse("enter the password"), None);
    }

    #[test]
    fn series() {
        assert_eq!(close_names("close orbit player"), Some((vec!["orbit player".to_string()], false)));
        assert_eq!(close_names("close quill sketch and orbit player"), Some((vec!["quill sketch".to_string(), "orbit player".to_string()], false)));
        assert_eq!(close_names("quit spotify, teams and zoom"), Some((vec!["spotify".to_string(), "teams".to_string(), "zoom".to_string()], true)));
        assert_eq!(close_names("close this video player"), None);
        assert!(names_open_app("orbit player", "Doc1 - Orbit Player", "orbitplayer.exe"));
        assert!(names_open_app("media player", "Media Player", "Microsoft.Media.Player.exe"));
        assert!(names_open_app("teams", "Chat | Microsoft Teams", "ms-teams.exe"));
        assert!(!names_open_app("chat", "Chat | Microsoft Teams", "ms-teams.exe"));
        assert!(!names_open_app("video player", "Funny cats - YouTube - Google Chrome", "chrome.exe"));
        assert_eq!(split_series("close it and open paint"), ["close it", "open paint"]);
        assert_eq!(split_series("open notepad, then type hello"), ["open notepad", "type hello"]);
        assert_eq!(split_series("open paint and then draw a house"), ["open paint", "draw a house"]);
        assert_eq!(split_series("Open Chrome. Go to Gmail. Compose."), ["Open Chrome", "Go to Gmail", "Compose"]);
        assert_eq!(split_series("go to drafts and create new draft"), ["go to drafts", "create new draft"]);
        assert_eq!(split_series("clear that message and type hello"), ["clear that message", "type hello"]);
        assert_eq!(split_series("open chrome then new tab then go to youtube"), ["open chrome", "new tab", "go to youtube"]);
        // One step: "and" inside the thing.
        assert_eq!(split_series("search for salt and pepper"), ["search for salt and pepper"]);
        assert_eq!(split_series("draw a house, tree and garden"), ["draw a house, tree and garden"]);
        assert_eq!(split_series("remove everything apart from the circle and the status bar"), ["remove everything apart from the circle and the status bar"]);
        assert_eq!(split_series("send hi to pavan and ravi"), ["send hi to pavan and ravi"]);
        assert_eq!(split_series("open paint"), ["open paint"]);
        // The simple lead steps: these run without the planner.
        let lead = |s: &str| split_series(s).iter().take_while(|p| parse(p).is_some()).count();
        assert_eq!(lead("close it and open paint"), 2);
        assert_eq!(lead("open notepad and type hello"), 1);
        assert_eq!(lead("draw a circle and open paint"), 0);
        assert_eq!(lead("open chrome then new tab then go to youtube"), 3);
    }
}
