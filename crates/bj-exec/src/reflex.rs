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
            re(r"^(?:search|look up|find)\s+(?:for\s+)?(.+?)\s+(?:on|in|using)\s+(youtube|google maps|google|the web|amazon|flipkart|wikipedia|github|maps|swiggy)$"),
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
        window: re(r"^(minimi[sz]e|maximi[sz]e|restore)(?:\s+(?:this|the|current|that))?(?:\s+window)?$"),
    })
}

/// Words that mean the intent is more than one simple action.
fn compound(s: &str) -> bool {
    s.contains(" and ") || s.contains(" then ") || s.contains(',') || s.contains(';')
}

pub fn parse(intent: &str) -> Option<Reflex> {
    let s = intent.trim().trim_end_matches(['.', '!', '?']).to_lowercase();
    let s = s.trim_start_matches("please ").trim_end_matches(" please").trim().to_string();
    if s.is_empty() {
        return None;
    }
    if let Some(w) = web(&s) {
        return Some(w);
    }
    if compound(&s) {
        return None;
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
        if app.split_whitespace().count() <= 4 && !app.contains("settings") {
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
        // Not reflexes:
        assert_eq!(parse("Open Notepad, type hello and save it"), None);
        assert_eq!(parse("open the file report.docx"), None);
        assert_eq!(parse("open a new tab"), None);
        assert_eq!(parse("open the frobnicator settings"), None);
        assert_eq!(parse("up"), None);
    }
}
