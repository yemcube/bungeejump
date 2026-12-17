//! OS-neutral platform layer (review E9). Every backend implements [`Platform`] with the same
//! eight neutral operations: snapshot, subscribe, resolve, perform, inject, capture, ocr, capabilities.
//! Backends: Windows (UI Automation + SendInput, `win`) and macOS (Accessibility + CGEvent, `mac`).

use anyhow::Result;
use std::time::Duration;

pub mod names;

#[cfg(windows)]
pub mod win;

#[cfg(target_os = "macos")]
pub mod mac;

/// The kill switch (Esc), takeover detection and run arming, for whichever OS this is.
/// On other systems every function is a no-op.
pub mod kill {
    #[cfg(target_os = "macos")]
    pub use crate::mac::kill::*;
    #[cfg(windows)]
    pub use crate::win::kill::*;

    #[cfg(not(any(windows, target_os = "macos")))]
    mod none {
        pub fn install() {}
        pub fn requested() -> bool {
            false
        }
        pub fn arm() {}
        pub fn disarm() {}
        pub fn request() {}
        pub fn set_takeover(_on: bool) {}
        pub fn hold(_on: bool) {}
        pub fn reason() -> &'static str {
            ""
        }
        pub fn armed() -> bool {
            false
        }
        pub fn note_injected() {}
        pub fn stats() -> Option<(u64, u64)> {
            None
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    pub use none::*;
}

#[cfg(windows)]
mod glow;
#[cfg(windows)]
#[path = "camera.rs"]
mod cam;

/// One photo from the user's webcam.
pub mod camera {
    /// PNG bytes and size, at most `max_w` wide. Opens the camera for about a second.
    pub fn photo(max_w: u32) -> anyhow::Result<(Vec<u8>, u32, u32)> {
        #[cfg(windows)]
        {
            crate::cam::photo(max_w)
        }
        #[cfg(not(windows))]
        {
            let _ = max_w;
            anyhow::bail!("the camera is not supported on this platform yet")
        }
    }
}

/// The glow along the screen's edges while a task runs (Windows; elsewhere nothing yet).
pub mod overlay {
    /// Ring the element at `rect` for at least `ms` (what `Platform::highlight` does on Windows).
    pub fn target(rect: crate::Rect, label: &str, ms: u64) {
        #[cfg(windows)]
        crate::glow::target(rect, label.to_string(), ms);
        #[cfg(not(windows))]
        let _ = (rect, label, ms);
    }
    pub fn working(on: bool) {
        #[cfg(windows)]
        crate::glow::working(on);
        #[cfg(not(windows))]
        let _ = on;
    }
    /// Draw `text` on the user's screen for `ms` (bungeejump's way of talking back).
    pub fn note(text: &str, ms: u64) {
        #[cfg(windows)]
        crate::glow::note(text.to_string(), ms);
        #[cfg(not(windows))]
        let _ = (text, ms);
    }
    /// How long a note of this text stays up: long enough to read it.
    pub fn read_ms(text: &str) -> u64 {
        (2200 + 60 * text.chars().count() as u64).clamp(3500, 20000)
    }
    /// Show a yes/no question with Yes and No buttons until [`note_hide`].
    pub fn ask(text: &str) {
        #[cfg(windows)]
        crate::glow::ask(text.to_string());
        #[cfg(not(windows))]
        let _ = text;
    }
    pub fn note_hide() {
        #[cfg(windows)]
        crate::glow::note_hide();
    }
    /// Where a click on the question's Yes (true) or No (false) goes.
    pub fn on_answer(f: Box<dyn Fn(bool) + Send + Sync>) {
        #[cfg(windows)]
        crate::glow::on_answer(f);
        #[cfg(not(windows))]
        let _ = f;
    }
}

/// The talk key: hold to talk, double-press for hands-free (Windows; elsewhere not yet).
pub mod talk {
    #[cfg(windows)]
    pub use crate::win::talk::*;

    #[cfg(not(windows))]
    mod none {
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub enum TalkEvent {
            Down,
            Up,
            Captured(u32),
        }
        pub fn set_key(_vk: u32) {}
        pub fn key() -> u32 {
            0
        }
        pub fn subscribe(_tx: std::sync::mpsc::Sender<TalkEvent>) {}
        pub fn capture() {}
        pub fn cancel_capture() {}
        pub fn supported() -> bool {
            false
        }
        pub fn key_name(_vk: u32) -> String {
            String::new()
        }
        pub const DEFAULT_KEY: u32 = 0;
    }
    #[cfg(not(windows))]
    pub use none::*;
}

/// The platform backend for this OS.
pub fn native() -> Result<Box<dyn Platform>> {
    #[cfg(windows)]
    {
        Ok(Box::new(win::WinPlatform::new()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(mac::MacPlatform::new()?))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        anyhow::bail!("this build has no backend for this OS yet")
    }
}

/// Where bungeejump keeps its data (caches, logs, memory, usage): `%LOCALAPPDATA%\bungeejump` on
/// Windows, `~/Library/Application Support/bungeejump` on macOS.
pub fn data_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Ok(d) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(d).join("bungeejump");
    }
    #[cfg(target_os = "macos")]
    if let Ok(h) = std::env::var("HOME") {
        return PathBuf::from(h).join("Library").join("Application Support").join("bungeejump");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    if let Ok(h) = std::env::var("HOME") {
        return PathBuf::from(h).join(".local").join("share").join("bungeejump");
    }
    PathBuf::from(".").join("bungeejump")
}

/// The OS name the planner is told about ("Windows" or "macOS").
pub const OS_NAME: &str = if cfg!(target_os = "macos") { "macOS" } else { "Windows" };

/// Tag placed in `dwExtraInfo` (Windows) or `kCGEventSourceUserData` (macOS) of every injected input event, so the kill switch and the
/// self-protection layer can tell our input from the user's (review C4, C8).
pub const INJECT_TAG: usize = 0x424A_4A55;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn center(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

/// Synthetic pointer input at screen coordinates (Windows: physical pixels; macOS: global display
/// points), for canvases and other UIs
/// without accessible elements.
#[derive(Debug, Clone, PartialEq)]
pub enum Pointer {
    /// `button`: "left" | "right" | "middle"; `count` 2 = double click.
    Click { x: i32, y: i32, button: String, count: u8 },
    /// Press at `from`, move in small steps, release at `to` (draw, move, resize, select).
    Drag { from: (i32, i32), to: (i32, i32), button: String },
    /// Wheel at a point: positive `clicks` scroll down.
    Scroll { x: i32, y: i32, clicks: i32 },
    Hover { x: i32, y: i32 },
}

/// An installed app the platform can launch.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub name: String,
    /// Launch id (Windows: AppUserModelID or a path; macOS: the .app bundle path).
    pub id: String,
}

/// A screenshot of a window, for the vision fallback.
#[derive(Debug, Clone)]
pub struct Shot {
    pub png: Vec<u8>,
    /// The window's rectangle on screen (physical pixels; display points on macOS).
    pub rect: Rect,
    /// Screenshot pixels per screen pixel (per point on macOS, where a Retina shot may be up to 2).
    pub scale: f32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default)]
pub struct WindowInfo {
    /// Native handle (HWND on Windows, window number on macOS).
    pub handle: isize,
    pub title: String,
    pub class: String,
    pub pid: u32,
    pub process: String,
}

/// One accessibility node, flattened. `index` is its position in [`Snapshot::nodes`].
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub index: usize,
    /// Neutral lower-case role: button, edit, document, menuitem, listitem, window, ...
    pub role: String,
    pub name: String,
    /// Text value; never read for password fields.
    pub value: Option<String>,
    pub automation_id: String,
    pub enabled: bool,
    pub offscreen: bool,
    pub is_password: bool,
    /// Checkbox / toggle state, for elements that have one.
    pub toggled: Option<bool>,
    pub rect: Rect,
    pub depth: u16,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub window: WindowInfo,
    pub nodes: Vec<Node>,
    pub took: Duration,
}

/// How a program step names an element.
#[derive(Debug, Clone)]
pub enum Selector {
    /// Index into the last snapshot's nodes.
    Index(usize),
    /// Live query; all present fields must match.
    Query {
        role: Option<String>,
        name: Option<String>,
        name_re: Option<regex::Regex>,
        automation_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum Action {
    Press,
    SetValue(String),
    Select(String),
    Toggle(bool),
    Focus,
    Expand,
    ScrollIntoView,
    Scroll { down: bool, amount: u32 },
    FindInList(String),
}

/// What a successful perform did, for the trace and for retry rules.
#[derive(Debug, Clone)]
pub struct Performed {
    /// Mechanism used: "invoke", "select", "toggle", "expand", "value", "keys", "click", ...
    pub via: &'static str,
    /// True when the mechanism did not return within its budget (for example a blocking Invoke).
    pub pending: bool,
}

/// A resolved element: a handle into the backend's live element table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementRef(pub usize);

pub trait Platform {
    /// Topmost user window that is not bungeejump's own console or UI.
    fn target_window(&mut self) -> Result<WindowInfo>;
    fn foreground_window(&mut self) -> Result<WindowInfo>;
    /// Visible top-level windows in z-order, own windows excluded.
    fn windows(&mut self) -> Result<Vec<WindowInfo>>;
    fn activate(&mut self, window: &WindowInfo) -> Result<()>;
    /// Launch or switch to an app and activate its window. Returns true when a new window appeared.
    fn launch(&mut self, app: &str) -> Result<bool>;

    fn snapshot(&mut self, window: &WindowInfo) -> Result<Snapshot>;
    /// Resolve against the last snapshot (Index) or live in the foreground window, then in the other
    /// windows of the same process (Query). Waits up to `timeout`.
    fn resolve(&mut self, selector: &Selector, timeout: Duration) -> Result<ElementRef>;
    fn describe(&mut self, el: ElementRef) -> Result<Node>;
    /// The element with keyboard focus.
    fn focused(&mut self) -> Result<ElementRef>;
    fn read_value(&mut self, el: ElementRef) -> Result<Option<String>>;
    fn perform(&mut self, el: ElementRef, action: &Action) -> Result<Performed>;

    fn inject_text(&mut self, text: &str) -> Result<()>;
    /// Paste `text` with ctrl+v wherever the focus is (a design canvas, not only text fields),
    /// keeping the user's clipboard: what was on it comes back afterwards.
    fn paste_anywhere(&mut self, _text: &str) -> Result<()> {
        anyhow::bail!("pasting is not supported on this platform")
    }
    /// Paste a picture (RGBA, `w` x `h`) with ctrl+v, keeping the user's clipboard.
    fn paste_image(&mut self, _rgba: &[u8], _w: u32, _h: u32) -> Result<()> {
        anyhow::bail!("pasting pictures is not supported on this platform")
    }
    /// Chord such as "ctrl+shift+s", "enter", "alt+f4".
    fn inject_keys(&mut self, chord: &str) -> Result<()>;
    fn click(&mut self, x: i32, y: i32) -> Result<()>;

    /// True when the user pressed the kill key (Esc) since the last call.
    /// Is there an element (in the foreground app's windows) of this role whose *value* matches?
    /// For expectations only; does not disturb the digest's element table.
    fn value_exists(&mut self, role: Option<&str>, re: &regex::Regex) -> Result<bool>;
    /// Number of named, on-screen elements in a window; does not disturb the digest's element table.
    fn readable_count(&mut self, w: &WindowInfo) -> Result<usize>;
    /// Activate an existing window of this app, if there is one.
    fn switch_to(&mut self, _app: &str) -> Result<Option<WindowInfo>> {
        Ok(None)
    }
    /// "minimize" | "maximize" | "restore".
    fn set_window_state(&mut self, _w: &WindowInfo, _state: &str) -> Result<()> {
        anyhow::bail!("not supported on this platform")
    }
    /// Ask this exact window to close (as its own close button would; the app may ask to save).
    fn close_window(&mut self, _w: &WindowInfo) -> Result<()> {
        anyhow::bail!("not supported on this platform")
    }
    /// Move and size the window in its screen's work area: "left", "right", "top", "bottom",
    /// "top-left", "top-right", "bottom-left", "bottom-right", "quarter" (nearest corner),
    /// "left-third", "center-third", "right-third", "center", "maximize", "next-monitor".
    fn place_window(&mut self, _w: &WindowInfo, _place: &str) -> Result<()> {
        anyhow::bail!("not supported on this platform")
    }
    /// The app's windows, front to back.
    fn app_windows(&mut self, app: &str) -> Result<Vec<WindowInfo>> {
        let al = app.trim().to_lowercase();
        Ok(self.windows()?.into_iter().filter(|w| w.process.to_lowercase().trim_end_matches(".exe") == al || w.title.to_lowercase() == al).collect())
    }
    /// Master volume (0..1) and mute state of the default output device.
    fn volume(&mut self) -> Result<(f32, bool)> {
        anyhow::bail!("not supported on this platform")
    }
    fn set_volume(&mut self, _level: Option<f32>, _mute: Option<bool>) -> Result<()> {
        anyhow::bail!("not supported on this platform")
    }
    /// How many usable (on-screen, enabled) elements a query selector matches right now.
    fn count(&mut self, _sel: &Selector) -> Result<usize> {
        Ok(1)
    }
    /// Pointer input (click with any button / double click, drag, wheel, hover) at screen coordinates.
    fn pointer(&mut self, _p: &Pointer) -> Result<()> {
        anyhow::bail!("pointer input is not supported on this platform")
    }
    /// Installed apps (cached; may be empty while the index loads).
    fn apps(&mut self) -> Vec<App> {
        vec![]
    }
    /// Open a web address, in a named browser ("chrome", "edge", "firefox", "brave") or the default one.
    fn open_url(&mut self, _url: &str, _browser: Option<&str>) -> Result<()> {
        anyhow::bail!("opening web pages is not supported on this platform")
    }
    /// Screenshot of a window, scaled so its longer edge is at most `max_edge` pixels.
    fn capture(&mut self, _w: &WindowInfo, _max_edge: u32) -> Result<Shot> {
        anyhow::bail!("screenshots are not supported on this platform")
    }
    /// Outline `rect` on screen with a label for `ms` (shows what is about to be clicked; Guide mode).
    fn highlight(&mut self, _rect: Rect, _label: &str, _ms: u64) {}
    /// Background mode: never move the mouse, send keys or change the foreground window; act only
    /// through accessibility patterns.
    fn set_background(&mut self, _on: bool) {}
    fn kill_requested(&mut self) -> bool;
    /// Clear the kill flag at the start of a run.
    fn arm_kill(&mut self) {}
    /// The run ended: Esc is the user's again.
    fn disarm_kill(&mut self) {}
    /// (real kill key seen, last injected event), Unix ns, once a kill happened.
    fn kill_stats(&mut self) -> Option<(u64, u64)> {
        None
    }
}

pub fn neutral_role(role: &str) -> String {
    let r = role.to_ascii_lowercase();
    match r.as_str() {
        "dialog" | "pane_window" => "window".into(),
        "textbox" | "textfield" | "input" | "searchbox" => "edit".into(),
        "link" => "hyperlink".into(),
        "dropdown" | "select" => "combobox".into(),
        "tab_item" | "tab item" => "tabitem".into(),
        "menu_item" | "menu item" => "menuitem".into(),
        "list_item" | "list item" | "option" => "listitem".into(),
        _ => r,
    }
}

/// Loose name match used by selectors: case-insensitive, ignores accelerator ampersands,
/// trailing ellipsis and trailing colon.
pub fn names_match(want: &str, have: &str) -> bool {
    fn norm(s: &str) -> String {
        let s = s.replace('&', "").replace('\u{2026}', "").replace("...", "");
        s.trim().trim_end_matches(':').trim().to_lowercase()
    }
    let (w, h) = (norm(want), norm(have));
    !w.is_empty() && w == h
}

/// Whether pasted `text` has landed in a field, from its value before and now. A field whose value
/// changes for another reason first (a browser address bar shows the full URL once focused) must not
/// count: restoring the old clipboard then makes the late paste insert the user's clipboard instead.
/// So it has landed when the value shows the text's start; a value that changed but never shows it
/// (a rich editor that reads back differently) counts after 700 ms.
pub fn paste_landed(text: &str, before: &Option<String>, now: Option<String>, changed_at: &std::cell::Cell<Option<std::time::Instant>>) -> Option<bool> {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (Some(b), Some(now)) = (before, now) else { return None };
    let want: String = squash(text).chars().take(24).collect();
    if !want.is_empty() && squash(&now).contains(&want) && (squash(b) != squash(&now) || !squash(b).contains(&want)) {
        return Some(true);
    }
    if now != *b {
        let t = changed_at.get().unwrap_or_else(|| {
            let t = std::time::Instant::now();
            changed_at.set(Some(t));
            t
        });
        return Some(t.elapsed() >= std::time::Duration::from_millis(700));
    }
    Some(false)
}

#[cfg(test)]
mod paste_tests {
    use super::paste_landed;
    use std::cell::Cell;

    #[test]
    fn address_bar_change_is_not_the_paste() {
        let c = Cell::new(None);
        let before = Some("example.com".to_string());
        // Focusing the address bar shows the full URL: not our paste yet.
        assert_eq!(paste_landed("https://example.com/a", &before, Some("https://example.com/".into()), &c), Some(false));
        assert_eq!(paste_landed("https://example.com/a", &before, Some("https://example.com/a".into()), &c), Some(true));
        assert_eq!(paste_landed("hello there", &None, Some("x".into()), &c), None);
    }
}
