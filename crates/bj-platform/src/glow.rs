//! On-screen motion for what bungeejump does (Windows), drawn on click-through layered windows
//! with per-pixel alpha:
//! - the target ring: a soft teal glow around the element it is about to use. It lands with a
//!   bungee bounce, a bright comet runs around its edge, a ripple goes out at the moment of the
//!   click and a small glass label says what it is. When the next target comes, the same ring
//!   springs over to it instead of blinking out and in.
//! - the working aura: a faint glow along the edges of the screen while a task runs, with colour
//!   slowly flowing around it.
//! - the note: how bungeejump talks back. A dark glass card near the top of the screen with the
//!   answer, question or problem in large text (it grows with the text); questions get Yes and No
//!   buttons that can be clicked, or answered by voice.
//! Everything runs on one thread; nothing is drawn (and the thread sleeps) when nothing shows.
//! With animations turned off in Windows, things fade in and out without moving.

use super::Rect;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

enum Cmd {
    Target { rect: Rect, label: String, ms: u64 },
    Working(bool),
    Note { text: String, ask: bool, ms: u64 },
    NoteHide,
}

static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

fn send(c: Cmd) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("bj-glow".into()).spawn(move || run(rx));
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(c);
}

/// Ring the element at `rect` (screen pixels) for at least `ms`, labelled `label`.
pub fn target(rect: Rect, label: String, ms: u64) {
    if rect.is_empty() || std::env::var_os("BJ_NO_HIGHLIGHT").is_some() {
        return;
    }
    send(Cmd::Target { rect, label, ms });
}

/// Show or hide the working aura around the screen the user is on.
pub fn working(on: bool) {
    if std::env::var_os("BJ_NO_HIGHLIGHT").is_some() {
        return;
    }
    send(Cmd::Working(on));
}

/// Show `text` on screen for `ms` (replacing the note that is up).
pub fn note(text: String, ms: u64) {
    if notes_off() || text.trim().is_empty() {
        return;
    }
    send(Cmd::Note { text, ask: false, ms });
}

/// Show a yes/no question with clickable Yes and No buttons until [`note_hide`]. A click calls
/// the function given to [`on_answer`].
pub fn ask(text: String) {
    if notes_off() {
        return;
    }
    send(Cmd::Note { text, ask: true, ms: 0 });
}

pub fn note_hide() {
    if notes_off() {
        return;
    }
    send(Cmd::NoteHide);
}

/// Where a click on Yes (true) or No (false) goes.
pub fn on_answer(f: Box<dyn Fn(bool) + Send + Sync>) {
    let _ = ANSWER.set(f);
}

fn notes_off() -> bool {
    std::env::var_os("BJ_NO_NOTES").is_some()
}

static ANSWER: OnceLock<Box<dyn Fn(bool) + Send + Sync>> = OnceLock::new();
/// The note's buttons in its window's pixels (left, top, right, bottom): Yes, No.
static BUTTONS: Mutex<[(i32, i32, i32, i32); 2]> = Mutex::new([(0, 0, 0, 0); 2]);
/// A question is up and not answered yet.
static ASKING: AtomicBool = AtomicBool::new(false);
/// The button under the mouse: -1 none, 0 Yes, 1 No.
static HOVER: AtomicI32 = AtomicI32::new(-1);

// ---------------------------------------------------------------------------------------------
// Colour and maths helpers. Pixels are premultiplied BGRA (what UpdateLayeredWindow wants).

#[derive(Clone, Copy, Default)]
struct Px {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl Px {
    fn rgb(c: (f32, f32, f32), a: f32) -> Px {
        Px { r: c.0 * a, g: c.1 * a, b: c.2 * a, a }
    }
    /// `top` over `self`.
    fn over(self, top: Px) -> Px {
        let k = 1.0 - top.a;
        Px { r: top.r + self.r * k, g: top.g + self.g * k, b: top.b + self.b * k, a: top.a + self.a * k }
    }
    /// Light added on top (the comet), keeping alpha in range.
    fn add(self, c: (f32, f32, f32), k: f32) -> Px {
        Px { r: self.r + c.0 * k, g: self.g + c.1 * k, b: self.b + c.2 * k, a: (self.a + k).min(1.0) }
    }
    fn pack(self) -> u32 {
        let a = self.a.clamp(0.0, 1.0);
        let c = |v: f32| (v.clamp(0.0, a) * 255.0 + 0.5) as u32;
        ((a * 255.0 + 0.5) as u32) << 24 | c(self.r) << 16 | c(self.g) << 8 | c(self.b)
    }
}

const TEAL: (f32, f32, f32) = (45.0 / 255.0, 212.0 / 255.0, 191.0 / 255.0);
const MINT: (f32, f32, f32) = (153.0 / 255.0, 246.0 / 255.0, 228.0 / 255.0);
const SKY: (f32, f32, f32) = (56.0 / 255.0, 189.0 / 255.0, 248.0 / 255.0);
const SNOW: (f32, f32, f32) = (0.93, 1.0, 0.98);
const INK: (f32, f32, f32) = (14.0 / 255.0, 21.0 / 255.0, 19.0 / 255.0);

fn mix3(a: (f32, f32, f32), b: (f32, f32, f32), k: f32) -> (f32, f32, f32) {
    (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k, a.2 + (b.2 - a.2) * k)
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

fn smooth(x: f32) -> f32 {
    let x = clamp01(x);
    x * x * (3.0 - 2.0 * x)
}

fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - clamp01(x)).powi(3)
}

/// Overshoots a little before settling (the label's pop).
fn ease_out_back(x: f32) -> f32 {
    let x = clamp01(x);
    let c = 1.6;
    1.0 + (c + 1.0) * (x - 1.0).powi(3) + c * (x - 1.0).powi(2)
}

/// Signed distance from (px, py) to a rounded rectangle (centre, half size, corner radius).
fn sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// exp(-x²/2σ²) from a table (this runs for every pixel of every frame).
fn gauss(x: f32, sigma: f32) -> f32 {
    static T: OnceLock<[f32; 257]> = OnceLock::new();
    let t = T.get_or_init(|| std::array::from_fn(|i| (-((i as f32 / 64.0).powi(2)) / 2.0).exp()));
    let u = x.abs() / sigma * 64.0;
    if u >= 256.0 {
        return 0.0;
    }
    let i = u as usize;
    let f = u - i as f32;
    t[i] + (t[i + 1] - t[i]) * f
}

/// A damped spring (underdamped: it overshoots once, like a bungee cord).
#[derive(Clone, Copy, Default)]
struct Spring {
    x: f32,
    v: f32,
}

impl Spring {
    fn step(&mut self, target: f32, dt: f32, freq: f32, damping: f32) {
        let w = std::f32::consts::TAU * freq;
        let mut left = dt;
        while left > 0.0 {
            let h = left.min(0.004);
            let a = -2.0 * damping * w * self.v - w * w * (self.x - target);
            self.v += a * h;
            self.x += self.v * h;
            left -= h;
        }
    }
    fn snap(&mut self, x: f32) {
        self.x = x;
        self.v = 0.0;
    }
}

fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// The monitor containing `r`: its full rectangle and its scale (1.0 at 96 dpi).
fn monitor_of(r: RECT) -> (RECT, f32) {
    unsafe {
        let m = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, (dx as f32 / 96.0).max(1.0))
    }
}

// ---------------------------------------------------------------------------------------------
// A click-through, always-on-top layered window with its own pixel buffer.

struct Layer {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u32,
    cap: (i32, i32),
    size: (i32, i32),
    shown: bool,
}

const CLASS: PCWSTR = w!("bjGlow");
const NOTE_CLASS: PCWSTR = w!("bjNote");

impl Layer {
    fn new() -> Option<Layer> {
        Layer::with_class(CLASS)
    }

    fn with_class(class: PCWSTR) -> Option<Layer> {
        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .ok()?;
            // Keep it out of screenshots (the AI's and the user's).
            if std::env::var_os("BJ_GLOW_CAPTURE").is_none() {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            let dc = CreateCompatibleDC(None);
            Some(Layer { hwnd, dc, bmp: HBITMAP::default(), bits: std::ptr::null_mut(), cap: (0, 0), size: (0, 0), shown: false })
        }
    }

    /// Make the buffer at least w x h and clear that area.
    fn begin(&mut self, w: i32, h: i32) -> bool {
        let (w, h) = (w.max(1), h.max(1));
        if w > self.cap.0 || h > self.cap.1 {
            let cap = ((w + 63) & !63, (h + 63) & !63);
            unsafe {
                let mut bi = BITMAPINFO::default();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = cap.0;
                bi.bmiHeader.biHeight = -cap.1;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                let mut bits = std::ptr::null_mut();
                let Ok(bmp) = CreateDIBSection(Some(self.dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                    return false;
                };
                SelectObject(self.dc, bmp.into());
                if !self.bmp.is_invalid() {
                    let _ = DeleteObject(self.bmp.into());
                }
                self.bmp = bmp;
                self.bits = bits as *mut u32;
                self.cap = cap;
            }
        }
        self.size = (w, h);
        let stride = self.cap.0 as usize;
        let px = self.pixels();
        for y in 0..h as usize {
            px[y * stride..y * stride + w as usize].fill(0);
        }
        true
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.cap.0 * self.cap.1) as usize) }
    }

    fn stride(&self) -> usize {
        self.cap.0 as usize
    }

    /// Put the buffer on screen with its top-left corner at (x, y).
    fn present(&mut self, x: i32, y: i32) {
        unsafe {
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let dst = POINT { x, y };
            let size = SIZE { cx: self.size.0, cy: self.size.1 };
            let src = POINT { x: 0, y: 0 };
            let _ = UpdateLayeredWindow(self.hwnd, None, Some(&dst), Some(&size), Some(self.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            if !self.shown {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                self.shown = true;
            }
        }
    }

    /// Clicks pass through (the default), or land on this window (a question's buttons).
    fn click_through(&self, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, if on { ex | t } else { ex & !t });
        }
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Label text, rendered once per label with GDI as a coverage mask.

struct Text {
    w: i32,
    h: i32,
    cov: Vec<u8>,
}

fn render_text(s: &str, px: i32) -> Option<Text> {
    let s: String = if s.chars().count() > 46 { s.chars().take(45).chain(['…']).collect() } else { s.to_string() };
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return None;
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(-px, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let old_font = SelectObject(dc, font.into());
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        let (w, h) = (sz.cx.max(1) + 2, sz.cy.max(1));
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old_bmp = SelectObject(dc, bmp.into());
                SetBkMode(dc, OPAQUE);
                SetBkColor(dc, COLORREF(0));
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                let _ = TextOutW(dc, 1, 0, &wide);
                let _ = GdiFlush();
                let src = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
                let cov = src.iter().map(|p| ((p >> 8) & 0xFF) as u8).collect();
                SelectObject(dc, old_bmp);
                let _ = DeleteObject(bmp.into());
                Some(Text { w, h, cov })
            }
            Err(_) => None,
        };
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        out
    }
}

// ---------------------------------------------------------------------------------------------
// The target ring.

struct Ring {
    layer: Option<Layer>,
    cx: Spring,
    cy: Spring,
    hx: Spring,
    hy: Spring,
    /// Where the springs are heading (centre, half size).
    goal: (f32, f32, f32, f32),
    scale: f32,
    label: String,
    text: Option<Text>,
    /// Label below the element (no room above it).
    below: bool,
    /// When the current target arrived, and when the ring is due to fade out.
    since: Instant,
    until: Instant,
    born: Instant,
    vis: f32,
    alive: bool,
    /// When it last faded out: a target soon after flies over from there.
    gone_at: Option<Instant>,
}

impl Ring {
    fn new() -> Ring {
        let now = Instant::now();
        Ring {
            layer: None,
            cx: Spring::default(),
            cy: Spring::default(),
            hx: Spring::default(),
            hy: Spring::default(),
            goal: (0.0, 0.0, 0.0, 0.0),
            scale: 1.0,
            label: String::new(),
            text: None,
            below: false,
            since: now,
            until: now,
            born: now,
            vis: 0.0,
            alive: false,
            gone_at: None,
        }
    }

    fn set(&mut self, r: Rect, label: String, ms: u64, motion: bool) {
        let now = Instant::now();
        let rc = RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
        let (mon, scale) = monitor_of(rc);
        self.scale = scale;
        let pad = 5.0 * scale;
        let goal = (
            (r.left + r.right) as f32 / 2.0,
            (r.top + r.bottom) as f32 / 2.0,
            (r.right - r.left) as f32 / 2.0 + pad,
            (r.bottom - r.top) as f32 / 2.0 + pad,
        );
        let recent = self.gone_at.is_some_and(|g| now.duration_since(g) < Duration::from_millis(1500));
        if !motion || (!self.alive && !recent) {
            // Arrive from slightly bigger: the spring pulls it in with one bounce.
            self.cx.snap(goal.0);
            self.cy.snap(goal.1);
            let grow = if motion { 1.22 } else { 1.0 };
            self.hx.snap(goal.2 * grow + if motion { 14.0 * scale } else { 0.0 });
            self.hy.snap(goal.3 * grow + if motion { 14.0 * scale } else { 0.0 });
            if !self.alive {
                self.born = now;
            }
        }
        self.goal = goal;
        if label != self.label || self.text.is_none() {
            self.text = render_text(&label, (13.0 * scale).round() as i32);
            self.label = label;
        }
        let label_h = 30.0 * scale;
        self.below = (r.top as f32) - label_h - 14.0 * scale < mon.top as f32;
        self.since = now;
        self.until = now + Duration::from_millis(ms.clamp(900, 15_000));
        self.alive = true;
        if self.layer.is_none() {
            self.layer = Layer::new();
        }
    }

    fn tick(&mut self, dt: f32, motion: bool) {
        if !self.alive {
            return;
        }
        let now = Instant::now();
        let (f, z) = (2.1, 0.52);
        if motion {
            self.cx.step(self.goal.0, dt, f, z);
            self.cy.step(self.goal.1, dt, f, z);
            self.hx.step(self.goal.2, dt, f, z);
            self.hy.step(self.goal.3, dt, f, z);
        } else {
            self.cx.snap(self.goal.0);
            self.cy.snap(self.goal.1);
            self.hx.snap(self.goal.2);
            self.hy.snap(self.goal.3);
        }
        let target = if now < self.until { 1.0 } else { 0.0 };
        let speed = if target > self.vis { 1.0 / 0.14 } else { 1.0 / 0.28 };
        self.vis = if target > self.vis { (self.vis + dt * speed).min(1.0) } else { (self.vis - dt * speed).max(0.0) };
        if target == 0.0 && self.vis <= 0.0 {
            self.alive = false;
            self.gone_at = Some(now);
            if let Some(l) = self.layer.as_mut() {
                l.hide();
            }
        }
    }

    fn render(&mut self, motion: bool) {
        if !self.alive {
            return;
        }
        let s = self.scale;
        let now = Instant::now();
        let age = now.duration_since(self.born).as_secs_f32();
        let since = now.duration_since(self.since).as_secs_f32();
        let (cx, cy) = (self.cx.x, self.cy.x);
        let (hx, hy) = (self.hx.x.max(4.0), self.hy.x.max(4.0));
        let radius = (10.0 * s).min(hx).min(hy);
        let margin = 30.0 * s;
        let vis = smooth(self.vis);

        // Label pill: pops in a beat after the ring lands.
        let la = if motion { ease_out_back((since - 0.12) / 0.38) } else { clamp01((since - 0.05) / 0.2) };
        let pill = self.text.as_ref().map(|t| {
            let ph = 26.0 * s;
            let pw = t.w as f32 + 34.0 * s;
            let gap = 9.0 * s + (1.0 - la) * 6.0 * s;
            let left = cx - hx;
            let top = if self.below { cy + hy + gap } else { cy - hy - gap - ph };
            (left, top, pw, ph)
        });

        // Window bounds: the ring with its glow, and the label.
        let mut x0 = cx - hx - margin;
        let mut y0 = cy - hy - margin;
        let mut x1 = cx + hx + margin;
        let mut y1 = cy + hy + margin;
        if let Some((l, t, w, h)) = pill {
            x0 = x0.min(l - 12.0 * s);
            y0 = y0.min(t - 12.0 * s);
            x1 = x1.max(l + w + 12.0 * s);
            y1 = y1.max(t + h + 12.0 * s);
        }
        let (ox, oy) = (x0.floor() as i32, y0.floor() as i32);
        let (w, h) = ((x1.ceil() as i32 - ox).max(1), (y1.ceil() as i32 - oy).max(1));
        let Some(layer) = self.layer.as_mut() else { return };
        if !layer.begin(w, h) {
            return;
        }
        let stride = layer.stride();
        let px = layer.pixels();

        let breathe = if motion { 0.82 + 0.18 * (age * std::f32::consts::TAU / 1.9).sin() } else { 0.9 };
        let sigma = 8.5 * s;
        let stroke_w = 2.0 * s;
        // The comet: a bright spot running around the edge, with a fading tail.
        let head = if motion { (age / 1.7).fract() } else { -10.0 };
        // The ripple: a ring of light leaving the element when the target arrives.
        let rip_t = since / 0.7;
        let rip = if motion && rip_t < 1.0 { Some((ease_out(rip_t) * 24.0 * s, (1.0 - rip_t).powf(1.6))) } else { None };
        // Land flash: the stroke shines for a moment as it arrives.
        let flash = (1.0 - since / 0.45).max(0.0).powi(2);
        let band_in = 12.0 * s;

        let lcx = cx - ox as f32;
        let lcy = cy - oy as f32;
        let mut shade = |x: usize, y: usize| {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = sdf(fx, fy, lcx, lcy, hx, hy, radius);
            if d < -band_in {
                return;
            }
            let mut p = Px::default();
            // Glow outside, a fainter one just inside.
            let g = if d > 0.0 { gauss(d, sigma) * 0.5 } else { gauss(d, 4.0 * s) * 0.22 };
            p = p.over(Px::rgb(TEAL, g * breathe));
            // Where along the edge this pixel is (0..1, clockwise), for the comet.
            let comet = if head >= 0.0 && d.abs() < 14.0 * s {
                let u = ((fy - lcy) / hy).atan2((fx - lcx) / hx) / std::f32::consts::TAU + 0.5;
                let behind = (head - u + 1.0).fract();
                // A soft bright head with a fading tail behind it.
                let ahead = 1.0 - behind;
                let tail = if behind < 0.28 { (1.0 - behind / 0.28).powi(2) } else { 0.0 };
                let head_k = gauss(behind.min(ahead), 0.03) * 0.4;
                tail * gauss(d, 4.5 * s) + head_k * gauss(d, 3.0 * s)
            } else {
                0.0
            };
            let sa = clamp01(1.0 - (d.abs() - stroke_w / 2.0));
            if sa > 0.0 {
                p = p.over(Px::rgb(mix3(TEAL, MINT, (0.35 + 0.65 * comet + flash).min(1.0)), sa * (0.85 + 0.15 * breathe)));
            }
            if comet > 0.0 {
                p = p.add(SNOW, comet * 0.75);
            }
            if let Some((e, a)) = rip {
                let dr = d - e;
                let k = gauss(dr, 2.6 * s) * a * 0.6;
                p = p.over(Px::rgb(MINT, k));
            }
            if p.a > 0.002 {
                let q = Px { r: p.r * vis, g: p.g * vis, b: p.b * vis, a: p.a * vis };
                px[y * stride + x] = q.pack();
            }
        };
        // Only the band around the edge is drawn; the inside stays clear.
        let (w_us, h_us) = (w as usize, h as usize);
        let inner_top = (lcy - hy + band_in).ceil().max(0.0) as usize;
        let inner_bot = (lcy + hy - band_in).floor().max(0.0) as usize;
        let inner_l = (lcx - hx + band_in).ceil().max(0.0) as usize;
        let inner_r = (lcx + hx - band_in).floor().max(0.0) as usize;
        for y in 0..h_us {
            if y > inner_top && y < inner_bot && inner_l < inner_r {
                for x in 0..inner_l.min(w_us) {
                    shade(x, y);
                }
                for x in inner_r.min(w_us)..w_us {
                    shade(x, y);
                }
            } else {
                for x in 0..w_us {
                    shade(x, y);
                }
            }
        }

        // The label: a dark glass pill with a breathing teal dot and white text.
        if let (Some((l, t, pw, ph)), Some(text)) = (pill, self.text.as_ref()) {
            let a = clamp01(la) * vis;
            if a > 0.01 {
                let (l, t) = (l - ox as f32, t - oy as f32);
                let (pcx, pcy, phx, phy) = (l + pw / 2.0, t + ph / 2.0, pw / 2.0, ph / 2.0);
                let dot = (l + 13.0 * s, pcy);
                let dot_r = 3.4 * s * (0.85 + 0.15 * breathe);
                let tx0 = (l + 23.0 * s).round() as i32;
                let ty0 = (pcy - text.h as f32 / 2.0).round() as i32;
                let y_lo = (t - 8.0 * s).floor().max(0.0) as usize;
                let y_hi = ((t + ph + 8.0 * s).ceil() as usize).min(h_us);
                let x_lo = (l - 8.0 * s).floor().max(0.0) as usize;
                let x_hi = ((l + pw + 8.0 * s).ceil() as usize).min(w_us);
                for y in y_lo..y_hi {
                    for x in x_lo..x_hi {
                        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                        let d = sdf(fx, fy, pcx, pcy, phx, phy, phy);
                        let shadow = if d > 0.0 { gauss(d, 4.0 * s) * 0.18 } else { 0.18 };
                        let body = clamp01(0.5 - d);
                        let mut p = Px::rgb((0.0, 0.0, 0.0), shadow * (1.0 - body));
                        if body > 0.0 {
                            // A hairline of teal along the pill's top edge catches the light.
                            let rim = clamp01(1.0 - (d + 1.0).abs()) * clamp01((pcy - fy) / phy + 0.2);
                            p = p.over(Px::rgb(mix3(INK, TEAL, rim * 0.6), body * 0.9));
                            let dd = ((fx - dot.0).powi(2) + (fy - dot.1).powi(2)).sqrt() - dot_r;
                            let da = clamp01(0.5 - dd);
                            if da > 0.0 {
                                p = p.over(Px::rgb(MINT, da));
                            }
                            let halo = gauss(dd.max(0.0), 3.0 * s) * 0.35 * breathe;
                            p = p.add(TEAL, halo * body * 0.5);
                            let (tx, ty) = (x as i32 - tx0, y as i32 - ty0);
                            if tx >= 0 && ty >= 0 && tx < text.w && ty < text.h {
                                let c = text.cov[(ty * text.w + tx) as usize] as f32 / 255.0;
                                if c > 0.0 {
                                    p = p.over(Px::rgb((0.96, 0.99, 0.98), c * body));
                                }
                            }
                        }
                        if p.a > 0.002 {
                            let q = Px { r: p.r * a, g: p.g * a, b: p.b * a, a: p.a * a };
                            let cur = px[y * stride + x];
                            let under = Px {
                                a: (cur >> 24) as f32 / 255.0,
                                r: ((cur >> 16) & 0xFF) as f32 / 255.0,
                                g: ((cur >> 8) & 0xFF) as f32 / 255.0,
                                b: (cur & 0xFF) as f32 / 255.0,
                            };
                            px[y * stride + x] = under.over(q).pack();
                        }
                    }
                }
            }
        }
        layer.present(ox, oy);
    }
}

// ---------------------------------------------------------------------------------------------
// The note: bungeejump's replies, drawn on the screen instead of spoken.

/// `s` word-wrapped to at most `max_w` pixels, as a coverage mask (GDI, Segoe UI).
fn render_block(s: &str, px: i32, weight: i32, max_w: i32) -> Option<Text> {
    let mut buf: Vec<u16> = s.encode_utf16().collect();
    if buf.is_empty() {
        return None;
    }
    let fmt = DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let old_font = SelectObject(dc, font.into());
        let mut rc = RECT { left: 0, top: 0, right: max_w.max(10), bottom: 0 };
        DrawTextW(dc, &mut buf, &mut rc, fmt | DT_CALCRECT);
        let (w, h) = (rc.right.max(1) + 2, rc.bottom.max(1));
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old_bmp = SelectObject(dc, bmp.into());
                SetBkMode(dc, OPAQUE);
                SetBkColor(dc, COLORREF(0));
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                let mut r = RECT { left: 1, top: 0, right: w, bottom: h };
                DrawTextW(dc, &mut buf, &mut r, fmt);
                let _ = GdiFlush();
                let src = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
                let cov = src.iter().map(|p| ((p >> 8) & 0xFF) as u8).collect();
                SelectObject(dc, old_bmp);
                let _ = DeleteObject(bmp.into());
                Some(Text { w, h, cov })
            }
            Err(_) => None,
        };
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        out
    }
}

/// Like [`render_block`], cut with "…" so it is at most `max_h` pixels tall.
fn render_fitting(s: &str, px: i32, weight: i32, max_w: i32, max_h: i32) -> Option<Text> {
    let mut t = render_block(s, px, weight, max_w)?;
    let chars: Vec<char> = s.chars().collect();
    let mut n = chars.len();
    while t.h > max_h && n > 20 {
        n = n * 85 / 100;
        let cut: String = chars[..n].iter().collect::<String>().trim_end().to_string() + "…";
        t = render_block(&cut, px, weight, max_w)?;
    }
    Some(t)
}

/// Coverage of `t` drawn with its top-left at (x0, y0), at pixel (x, y).
fn cov_at(t: &Text, x0: i32, y0: i32, x: usize, y: usize) -> f32 {
    let (tx, ty) = (x as i32 - x0, y as i32 - y0);
    if tx >= 0 && ty >= 0 && tx < t.w && ty < t.h {
        t.cov[(ty * t.w + tx) as usize] as f32 / 255.0
    } else {
        0.0
    }
}

struct Note {
    layer: Option<Layer>,
    text: Option<Text>,
    yes: Option<Text>,
    no: Option<Text>,
    hint: Option<Text>,
    ask: bool,
    on: bool,
    vis: f32,
    until: Option<Instant>,
    scale: f32,
    /// Window position on the screen and size (the card plus room for its shadow).
    pos: (i32, i32),
    size: (i32, i32),
    margin: f32,
    /// Buttons: left, top, width, height in window pixels.
    btn: [(f32, f32, f32, f32); 2],
    hover: i32,
    dirty: bool,
}

impl Note {
    fn new() -> Note {
        Note {
            layer: None,
            text: None,
            yes: None,
            no: None,
            hint: None,
            ask: false,
            on: false,
            vis: 0.0,
            until: None,
            scale: 1.0,
            pos: (0, 0),
            size: (0, 0),
            margin: 0.0,
            btn: [(0.0, 0.0, 0.0, 0.0); 2],
            hover: -1,
            dirty: false,
        }
    }

    /// Shown, fading or waiting for a click: the loop must keep coming back.
    fn alive(&self) -> bool {
        self.on || self.vis > 0.0
    }

    /// Fading in or out (or redrawing): the loop runs at frame rate.
    fn animating(&self) -> bool {
        (self.on && self.vis < 1.0) || (!self.on && self.vis > 0.0) || self.dirty
    }

    /// How long the loop may sleep before the note needs it.
    fn wake_in(&self) -> Option<Duration> {
        if !self.alive() {
            return None;
        }
        if self.ask {
            return Some(Duration::from_millis(30)); // keep the buttons' clicks and hover flowing
        }
        self.until.map(|u| u.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)))
    }

    fn set(&mut self, text: &str, ask: bool, ms: u64) {
        if self.layer.is_none() {
            self.layer = Layer::with_class(NOTE_CLASS);
        }
        // The screen the user is working on: the foreground window's, else the mouse's.
        let anchor = unsafe {
            let fg = GetForegroundWindow();
            let mut r = RECT::default();
            if !fg.is_invalid() && GetWindowRect(fg, &mut r).is_ok() && r.right > r.left {
                r
            } else {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + 1 }
            }
        };
        let (mon, s) = monitor_of(anchor);
        self.scale = s;
        let (mw, mh) = ((mon.right - mon.left) as f32, (mon.bottom - mon.top) as f32);
        let long = text.chars().count() > 180;
        let pad_x = 24.0 * s;
        let pad_y = 18.0 * s;
        let dot_room = 22.0 * s;
        let max_text_w = ((if long { 780.0 } else { 580.0 }) * s).min(mw * 0.62 - 2.0 * pad_x - dot_room).max(160.0 * s);
        self.text = render_fitting(text.trim(), (19.0 * s).round() as i32, 500, max_text_w as i32, (mh * 0.5) as i32);
        let (tw, th) = self.text.as_ref().map(|t| (t.w as f32, t.h as f32)).unwrap_or((0.0, 0.0));
        self.ask = ask;
        let (bh, gap) = (34.0 * s, 10.0 * s);
        let mut row_w = 0.0;
        if ask {
            self.yes = render_text("Yes", (15.0 * s).round() as i32);
            self.no = render_text("No", (15.0 * s).round() as i32);
            self.hint = render_text("or say yes / no", (13.0 * s).round() as i32);
            let bw = |t: &Option<Text>| t.as_ref().map(|t| t.w as f32 + 40.0 * s).unwrap_or(80.0 * s).max(84.0 * s);
            row_w = bw(&self.yes) + gap + bw(&self.no) + 14.0 * s + self.hint.as_ref().map(|t| t.w as f32).unwrap_or(0.0);
        }
        let card_w = (tw + dot_room + 2.0 * pad_x).max(row_w + 2.0 * pad_x + dot_room).max(260.0 * s);
        let card_h = pad_y + th + if ask { 16.0 * s + bh } else { 0.0 } + pad_y;
        self.margin = 26.0 * s;
        let (ww, wh) = ((card_w + 2.0 * self.margin).ceil() as i32, (card_h + 2.0 * self.margin).ceil() as i32);
        self.size = (ww, wh);
        self.pos = (mon.left + ((mw - ww as f32) / 2.0) as i32, mon.top + (mh * 0.07) as i32 - self.margin as i32);
        if ask {
            let bw = |t: &Option<Text>| t.as_ref().map(|t| t.w as f32 + 40.0 * s).unwrap_or(80.0 * s).max(84.0 * s);
            let top = self.margin + pad_y + th + 16.0 * s;
            let l = self.margin + pad_x + dot_room;
            let yw = bw(&self.yes);
            self.btn = [(l, top, yw, bh), (l + yw + gap, top, bw(&self.no), bh)];
            let mut b = BUTTONS.lock().unwrap();
            for (i, (bl, bt, bw, bh)) in self.btn.iter().enumerate() {
                b[i] = (*bl as i32, *bt as i32, (*bl + *bw) as i32, (*bt + *bh) as i32);
            }
        }
        ASKING.store(ask, Ordering::SeqCst);
        HOVER.store(-1, Ordering::SeqCst);
        self.hover = -1;
        if let Some(l) = &self.layer {
            l.click_through(!ask);
        }
        self.until = if ask { None } else { Some(Instant::now() + Duration::from_millis(ms.max(1500))) };
        self.on = true;
        self.dirty = true;
    }

    fn hide(&mut self) {
        ASKING.store(false, Ordering::SeqCst);
        if let Some(l) = &self.layer {
            l.click_through(true);
        }
        self.on = false;
    }

    fn tick(&mut self, dt: f32, motion: bool) {
        if self.on && self.until.is_some_and(|u| Instant::now() >= u) {
            self.hide();
        }
        // Answered by a click: the window stops taking clicks at once.
        if self.ask && self.on && !ASKING.load(Ordering::SeqCst) {
            if let Some(l) = &self.layer {
                l.click_through(true);
            }
        }
        let goal = if self.on { 1.0 } else { 0.0 };
        let rate = if motion { dt / 0.18 } else { dt / 0.12 };
        if self.vis < goal {
            self.vis = (self.vis + rate).min(1.0);
            self.dirty = true;
        } else if self.vis > goal {
            self.vis = (self.vis - rate).max(0.0);
            self.dirty = true;
        }
        let h = HOVER.load(Ordering::Relaxed);
        if h != self.hover {
            self.hover = h;
            self.dirty = true;
        }
    }

    fn render(&mut self, motion: bool) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let vis = self.vis;
        let s = self.scale;
        let (w, h) = self.size;
        let margin = self.margin;
        let Some(layer) = self.layer.as_mut() else { return };
        if vis <= 0.0 {
            layer.hide();
            return;
        }
        if !layer.begin(w, h) {
            return;
        }
        let stride = layer.stride();
        let px = layer.pixels();
        let (cw, ch) = (w as f32 - 2.0 * margin, h as f32 - 2.0 * margin);
        let (cx, cy, hx, hy) = (w as f32 / 2.0, h as f32 / 2.0, cw / 2.0, ch / 2.0);
        let radius = 16.0 * s;
        let pad_x = 24.0 * s;
        let pad_y = 18.0 * s;
        let text_x = (margin + pad_x + 22.0 * s).round() as i32;
        let text_y = (margin + pad_y).round() as i32;
        let dot = (margin + pad_x + 6.0 * s, margin + pad_y + 13.0 * s);
        let a = ease_out(vis);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = sdf(fx, fy, cx, cy, hx, hy, radius);
                // A soft shadow, a little below the card.
                let ds = sdf(fx, fy, cx, cy + 4.0 * s, hx, hy, radius);
                let shadow = if ds > 0.0 { gauss(ds, 11.0 * s) * 0.34 } else { 0.34 };
                let body = clamp01(0.5 - d);
                let mut p = Px::rgb((0.0, 0.0, 0.0), shadow * (1.0 - body));
                if body > 0.0 {
                    let rim = clamp01(1.0 - (d + 1.0).abs()) * clamp01((cy - fy) / hy + 0.3);
                    p = p.over(Px::rgb(mix3(INK, TEAL, rim * 0.7), body * 0.93));
                    let dd = ((fx - dot.0).powi(2) + (fy - dot.1).powi(2)).sqrt() - 4.0 * s;
                    p = p.over(Px::rgb(MINT, clamp01(0.5 - dd)));
                    p = p.add(TEAL, gauss(dd.max(0.0), 4.0 * s) * 0.25 * body);
                    if let Some(t) = &self.text {
                        let c = cov_at(t, text_x, text_y, x, y);
                        if c > 0.0 {
                            p = p.over(Px::rgb(SNOW, c * body));
                        }
                    }
                    if self.ask {
                        for (i, (bl, bt, bw, bh)) in self.btn.iter().enumerate() {
                            let bd = sdf(fx, fy, bl + bw / 2.0, bt + bh / 2.0, bw / 2.0, bh / 2.0, bh / 2.0);
                            let ba = clamp01(0.5 - bd);
                            if ba <= 0.0 {
                                continue;
                            }
                            let hot = self.hover == i as i32;
                            let (fill, fa, ink) = if i == 0 {
                                (if hot { MINT } else { TEAL }, 1.0, INK)
                            } else {
                                (SNOW, if hot { 0.22 } else { 0.12 }, SNOW)
                            };
                            p = p.over(Px::rgb(fill, ba * fa));
                            if i == 1 {
                                let edge = clamp01(1.0 - (bd + 0.75).abs());
                                p = p.over(Px::rgb(SNOW, edge * 0.35));
                            }
                            let label = if i == 0 { &self.yes } else { &self.no };
                            if let Some(t) = label {
                                let lx = (bl + (bw - t.w as f32) / 2.0).round() as i32;
                                let ly = (bt + (bh - t.h as f32) / 2.0).round() as i32;
                                let c = cov_at(t, lx, ly, x, y);
                                if c > 0.0 {
                                    p = p.over(Px::rgb(ink, c * ba));
                                }
                            }
                        }
                        if let Some(t) = &self.hint {
                            let (bl, bt, bw, bh) = self.btn[1];
                            let lx = (bl + bw + 14.0 * s).round() as i32;
                            let ly = (bt + (bh - t.h as f32) / 2.0).round() as i32;
                            let c = cov_at(t, lx, ly, x, y);
                            if c > 0.0 {
                                p = p.over(Px::rgb((0.62, 0.74, 0.71), c * body));
                            }
                        }
                    }
                }
                if p.a > 0.002 {
                    px[y * stride + x] = Px { r: p.r * a, g: p.g * a, b: p.b * a, a: p.a * a }.pack();
                }
            }
        }
        // Test hook: BJ_NOTE_DUMP=<file.png> saves the finished card, over grey, once.
        if vis >= 1.0 {
            if let Some(path) = std::env::var_os("BJ_NOTE_DUMP") {
                let mut rgb = Vec::with_capacity((w * h * 3) as usize);
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let p = px[y * stride + x];
                        let a = (p >> 24) as f32 / 255.0;
                        let bg = 0.55 * (1.0 - a);
                        let c = |v: u32| ((v as f32 / 255.0 + bg).min(1.0) * 255.0) as u8;
                        rgb.extend_from_slice(&[c((p >> 16) & 0xFF), c((p >> 8) & 0xFF), c(p & 0xFF)]);
                    }
                }
                let mut out = vec![];
                {
                    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
                    enc.set_color(png::ColorType::Rgb);
                    enc.set_depth(png::BitDepth::Eight);
                    if let Ok(mut wr) = enc.write_header() {
                        let _ = wr.write_image_data(&rgb);
                    }
                }
                let _ = std::fs::write(path, out);
            }
        }
        // It rises a few pixels as it appears.
        let rise = if motion { ((1.0 - a) * 10.0 * s) as i32 } else { 0 };
        layer.present(self.pos.0, self.pos.1 + rise);
    }
}

/// Which button is at (x, y) of the note's window: 0 Yes, 1 No, -1 none.
fn button_at(x: i32, y: i32) -> i32 {
    if !ASKING.load(Ordering::SeqCst) {
        return -1;
    }
    let b = BUTTONS.lock().unwrap();
    for (i, (l, t, r, bt)) in b.iter().enumerate() {
        if x >= *l && x < *r && y >= *t && y < *bt {
            return i as i32;
        }
    }
    -1
}

unsafe extern "system" fn note_proc(h: HWND, m: u32, wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    let xy = || ((lp.0 & 0xFFFF) as u16 as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32);
    match m {
        // Clicking the note never takes the focus from the app the user is in.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if HOVER.load(Ordering::Relaxed) >= 0 => {
            if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                SetCursor(Some(c));
                return LRESULT(1);
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy();
            HOVER.store(button_at(x, y), Ordering::Relaxed);
        }
        WM_LBUTTONUP => {
            let (x, y) = xy();
            let b = button_at(x, y);
            if b >= 0 && ASKING.swap(false, Ordering::SeqCst) {
                if let Some(f) = ANSWER.get() {
                    f(b == 0);
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

// ---------------------------------------------------------------------------------------------
// The working aura: four thin strips along the screen's edges.

struct Aura {
    layers: Vec<Layer>,
    mon: RECT,
    scale: f32,
    on: bool,
    vis: f32,
    born: Instant,
    alive: bool,
}

impl Aura {
    fn new() -> Aura {
        Aura { layers: vec![], mon: RECT::default(), scale: 1.0, on: false, vis: 0.0, born: Instant::now(), alive: false }
    }

    fn set(&mut self, on: bool) {
        if on && !self.on {
            // The screen the user is looking at: the one with the foreground window.
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(GetForegroundWindow(), &mut r);
            }
            let (mon, scale) = monitor_of(r);
            self.mon = mon;
            self.scale = scale;
            if !self.alive {
                self.born = Instant::now();
            }
            while self.layers.len() < 4 {
                match Layer::new() {
                    Some(l) => self.layers.push(l),
                    None => return,
                }
            }
            self.alive = true;
        }
        self.on = on;
    }

    fn tick(&mut self, dt: f32) {
        if !self.alive {
            return;
        }
        let target = if self.on { 1.0 } else { 0.0 };
        let speed = 1.0 / 0.45;
        self.vis = if target > self.vis { (self.vis + dt * speed).min(1.0) } else { (self.vis - dt * speed).max(0.0) };
        if !self.on && self.vis <= 0.0 {
            self.alive = false;
            for l in &mut self.layers {
                l.hide();
            }
        }
    }

    fn render(&mut self, motion: bool) {
        if !self.alive || self.layers.len() < 4 {
            return;
        }
        let t = self.born.elapsed().as_secs_f32();
        let m = self.mon;
        let (mw, mh) = (m.right - m.left, m.bottom - m.top);
        let th = (28.0 * self.scale).round() as i32;
        if mw < th * 4 || mh < th * 4 {
            return;
        }
        let vis = smooth(self.vis);
        let perim = 2.0 * (mw + mh) as f32;
        // Falloff from the edge inwards, the same for every strip.
        let fall: Vec<f32> = (0..th).map(|e| (1.0 - (e as f32 + 0.5) / th as f32).powf(2.0) * 0.78 * vis).collect();
        // Colour along the edge, flowing clockwise: teal, mint, sky.
        let color_at = |u: f32| -> (f32, f32, f32, f32) {
            let flow = if motion { t * 0.06 } else { 0.0 };
            let k = (u * 2.0 - flow).rem_euclid(1.0) * 3.0;
            let c = if k < 1.0 {
                mix3(TEAL, MINT, smooth(k))
            } else if k < 2.0 {
                mix3(MINT, SKY, smooth(k - 1.0))
            } else {
                mix3(SKY, TEAL, smooth(k - 2.0))
            };
            let pulse = if motion { 0.7 + 0.3 * ((u * 5.0 - t * 0.35) * std::f32::consts::TAU).sin() } else { 0.85 };
            (c.0, c.1, c.2, pulse)
        };
        // (x, y, w, h) of each strip, and how to map a pixel to (along-edge position, depth).
        let strips = [
            (m.left, m.top, mw, th, 0u8),
            (m.right - th, m.top + th, th, mh - 2 * th, 1),
            (m.left, m.bottom - th, mw, th, 2),
            (m.left, m.top + th, th, mh - 2 * th, 3),
        ];
        for (i, &(x, y, w, h, side)) in strips.iter().enumerate() {
            let layer = &mut self.layers[i];
            if !layer.begin(w, h) {
                continue;
            }
            let stride = layer.stride();
            let px = layer.pixels();
            let along = if side % 2 == 0 { w } else { h };
            // Premultiplied colour at full strength per position along the edge, and the falloff
            // per depth as 0..=256: each pixel is then four integer multiplies.
            let col: Vec<[u32; 4]> = (0..along)
                .map(|a| {
                    let p = a as f32;
                    let u = match side {
                        0 => p,
                        1 => mw as f32 + th as f32 + p,
                        2 => mw as f32 + mh as f32 + (mw as f32 - p),
                        _ => 2.0 * mw as f32 + mh as f32 + (mh as f32 - th as f32 - p),
                    } / perim;
                    let c = color_at(u);
                    let k = c.3;
                    [(c.0 * k * 255.0) as u32, (c.1 * k * 255.0) as u32, (c.2 * k * 255.0) as u32, (k * 255.0) as u32]
                })
                .collect();
            let fall_i: Vec<u32> = fall.iter().map(|f| (f * 256.0) as u32).collect();
            let shade = |c: &[u32; 4], f: u32| -> u32 { ((c[3] * f) >> 8) << 24 | ((c[0] * f) >> 8) << 16 | ((c[1] * f) >> 8) << 8 | ((c[2] * f) >> 8) };
            let (wu, hu, thu) = (w as usize, h as usize, th as usize);
            match side {
                0 | 2 => {
                    for yy in 0..hu {
                        let e = if side == 0 { yy } else { hu - 1 - yy };
                        let f = fall_i[e.min(thu - 1)];
                        let row = &mut px[yy * stride..yy * stride + wu];
                        for (xx, p) in row.iter_mut().enumerate() {
                            *p = shade(&col[xx], f);
                        }
                    }
                }
                _ => {
                    for yy in 0..hu {
                        // The ends of the side strips meet the top and bottom ones: soften them.
                        let from_end = yy.min(hu - 1 - yy) as f32;
                        let soft = ((0.55 + 0.45 * clamp01(from_end / th as f32)) * 256.0) as u32;
                        let row = &mut px[yy * stride..yy * stride + wu];
                        for (xx, p) in row.iter_mut().enumerate() {
                            let e = if side == 1 { wu - 1 - xx } else { xx };
                            *p = shade(&col[yy], (fall_i[e.min(thu - 1)] * soft) >> 8);
                        }
                    }
                }
            }
            layer.present(x, y);
        }
    }
}

// ---------------------------------------------------------------------------------------------

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    DefWindowProcW(h, m, wp, lp)
}

fn run(rx: Receiver<Cmd>) {
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: CLASS, ..Default::default() };
            RegisterClassW(&wc);
            let wc = WNDCLASSW { lpfnWndProc: Some(note_proc), hInstance: hinst.into(), lpszClassName: NOTE_CLASS, ..Default::default() };
            RegisterClassW(&wc);
        }
    }
    let mut ring = Ring::new();
    let mut aura = Aura::new();
    let mut note = Note::new();
    let mut last = Instant::now();
    let mut aura_drawn = Instant::now() - Duration::from_secs(1);
    let mut motion = animations_on();
    loop {
        let busy = ring.alive || aura.alive || note.animating();
        let first = if busy {
            rx.try_recv().ok()
        } else {
            // Idle: sleep until a command comes, or until the note needs the loop (its time is up,
            // or a question's buttons need their clicks handled).
            let got = match note.wake_in() {
                Some(d) => match rx.recv_timeout(d) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                },
            };
            if got.is_some() {
                motion = animations_on();
            }
            last = Instant::now();
            got
        };
        for c in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            match c {
                Cmd::Target { rect, label, ms } => ring.set(rect, label, ms, motion),
                Cmd::Working(on) => aura.set(on),
                Cmd::Note { text, ask, ms } => note.set(&text, ask, ms),
                Cmd::NoteHide => note.hide(),
            }
        }
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32().min(0.05);
        last = now;
        ring.tick(dt, motion);
        aura.tick(dt);
        note.tick(dt, motion);
        ring.render(motion);
        note.render(motion);
        // The aura moves slowly: 30 frames a second is plenty.
        if aura.alive && now.duration_since(aura_drawn) >= Duration::from_millis(32) {
            aura.render(motion);
            aura_drawn = now;
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // Pace to the display, at most about 60 frames a second.
        loop {
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(Duration::from_millis(16));
                break;
            }
            if Instant::now().duration_since(now) >= Duration::from_millis(14) || !(ring.alive || aura.alive || note.animating()) {
                break;
            }
        }
    }
}
